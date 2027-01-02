//! Our lists on the card's queues, in the engine's order (`docs/PC_RENDER.md`, "Submission").
//!
//! The engine takes lists, closes them, publishes them in batches, and a thread of its own gives those to its queues. It still does, but the
//! lists and queues it has are ours ([`super::objects`]). A list of the engine's is no more than an order: which lists of ours run, which
//! word it waits for, which it writes behind that ([`Order`]). Its five queues are five of the card's, and each gets that order as it is.
//! (With one of the card's for the four that only have dispatches a frame took as long; and what waits there for a word that is written later
//! has to be held back here, for a queue that waits does nothing else.)
//!
//! **Words.** The engine's queues wait for each other with words in memory whose values only rise. On the card each is a fence
//! ([`Signals`]): the write is a signal, the wait a wait, and either may come first. The memory follows when the card has come that far,
//! which a thread sees to ([`Submission::work`]): the engine's processor looks at some, and at the words of the batches.
//!
//! A list and its memory are used again when the card is through with their batch. What was used last is used next, so that few are in use. To begin
//! them anew takes the driver up to half a millisecond after a long list, so a thread of its own does it ahead ([`Submission::make_ready`]).
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, INFINITE, SetEvent, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST, WaitForSingleObject, WaitOnAddress,
    WakeByAddressAll,
};
use windows::core::Interface;

use super::carried::Ferry;
use super::clock;
use super::files::word;
use super::labels;
use super::mapper::Mapper;
use super::objects;
use super::recorder::{Lists, Open};
use super::slow::{self, On};
use crate::d3d::err;

/// The engine's queues: the one for graphics, four for dispatches alone.
pub(crate) const QUEUES: usize = 5;
/// Lists [`Submission::make_ahead`] makes for the graphics queue and for the others.
/// With short lists (`cut < 4096`, e.g. UMA Arc B390 at 256), up to 834 were seen in cutscenes (`[1200, 640]`).
/// With uncut lists on discrete Intel Arc (~50 lists/frame, ~63 peak in flight, 0 compute-queue lists),
/// `[384, 64]` gives >6x headroom while reclaiming ~700 MiB of pre-filled allocator VRAM.
const AHEAD: [usize; 2] = [1200, 640];
const AHEAD_UNCUT: [usize; 2] = [384, 64];

fn ahead_counts(uncut: bool) -> [usize; 2] {
    if uncut { AHEAD_UNCUT } else { AHEAD }
}
/// How often words are looked at that no signal of a batch tells of (milliseconds).
const LOOK: u32 = 1;

/// What the queues for dispatches are. On an Arc they are queues for everything, as builds of structures for rays on one for dispatches alone lose
/// the card (0x887A0006; larp-on-arc saw the same). `LARP_PC_RENDER_COMPUTE=1`: queues for dispatches there too, `0`: on no card.
fn dispatches() -> D3D12_COMMAND_LIST_TYPE {
    static KIND: OnceLock<D3D12_COMMAND_LIST_TYPE> = OnceLock::new();
    *KIND.get_or_init(|| {
        let own = match std::env::var("LARP_PC_RENDER_COMPUTE").ok().as_deref().map(str::trim) {
            Some("0") => false,
            Some("1") => true,
            _ => !super::card::intel(),
        };
        if own { D3D12_COMMAND_LIST_TYPE_COMPUTE } else { D3D12_COMMAND_LIST_TYPE_DIRECT }
    })
}

/// How long [`Submission::still`] waits for the card, and for lists that are not sent yet: another thread may be about to.
const THROUGH: Duration = Duration::from_millis(500);
const UNSENT: Duration = Duration::from_millis(20);

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One thing the engine's list has its queue do.
pub(crate) enum Order {
    /// Run a list of ours.
    Run(Open),
    /// Go on when the word there is at least so much.
    Wait { address: u64, value: u64 },
    /// Write it when all before is done. Others may wait for it.
    Write { address: u64, value: u64 },
    /// The same for a word nobody waits for: it may be late.
    Note { address: u64, value: u32 },
}

/// The most a thread sleeps on a word before it looks again by itself (milliseconds): should nobody wake it, that costs a moment and not the game.
const ASLEEP: u32 = 25;

/// How the engine's threads waited for words of ours: over at once, soon, by our call, by the time ([`ASLEEP`]); how long they slept in all.
static WAITS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SLEPT: AtomicU64 = AtomicU64::new(0);

/// A word of ours that the engine's processor looks at: how far a queue is.
#[repr(C, align(64))]
#[derive(Default)]
pub(crate) struct Word {
    value: AtomicU64,
    /// Events that somebody wants to be set, and from what value on.
    events: Mutex<Vec<(u64, usize)>>,
}

impl Word {
    pub(crate) fn address(&self) -> u64 {
        self.value.as_ptr() as u64
    }

    pub(crate) fn now(&self) -> u64 {
        self.value.load(Acquire)
    }

    pub(crate) fn reached(&self, value: u64) {
        self.value.store(value, Release);
        // Threads sleep on the word until it changes ([`Word::wait`]): Windows tells them, not the store.
        // SAFETY: an address is all this is: nothing is read there.
        unsafe { WakeByAddressAll(self.value.as_ptr().cast()) };
        lock(&self.events).retain(|&(from, event)| from > value || !set(event));
    }

    /// The calling thread sleeps until the word is at least `value`, compared as the engine does it: 56 bits, which may begin anew.
    pub(crate) fn wait(&self, value: u64) {
        let there = |now: u64| now.wrapping_sub(value) & 1 << 55 == 0;
        let over = |how: usize| {
            WAITS[how].fetch_add(1, Relaxed);
        };
        if there(self.now()) {
            return over(0);
        }
        // (Going to sleep and being woken takes longer than what is left of many of these waits.)
        for _ in 0..64 {
            std::hint::spin_loop();
            if there(self.now()) {
                return over(1);
            }
        }
        let since = Instant::now();
        let mut late = false;
        loop {
            let now = self.now();
            if there(now) {
                break;
            }
            // SAFETY: the word, and what it was, for as long as the call takes. (It comes back at once if that is not what is there any more.)
            late = unsafe { WaitOnAddress(self.value.as_ptr().cast(), (&raw const now).cast(), 8, Some(ASLEEP)) }.is_err();
        }
        SLEPT.fetch_add(since.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Card, since.elapsed());
        over(if late { 3 } else { 2 });
    }

    /// `event` is set as soon as the word is at least `value`.
    pub(crate) fn tell(&self, value: u64, event: usize) {
        let mut events = lock(&self.events);
        // (Under the lock: what is reached meanwhile finds it there.)
        if self.now() >= value {
            set(event);
        } else {
            events.push((value, event));
        }
    }
}

/// Sets an event of the engine's. `true`: it is done with.
fn set(event: usize) -> bool {
    // SAFETY: an event the engine gave us for this.
    let _ = unsafe { SetEvent(HANDLE(event as *mut _)) };
    true
}

/// A list and the memory its commands are in.
struct Pair {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    kind: usize,
    /// It is begun, and the card is not through with it; and whether it was sent to a queue.
    begun: bool,
    sent: bool,
    since: Instant,
}

/// Whether cross-queue wait elision is enabled (`LARP_SUBMIT_ELIDE`, default `true`).
fn elide_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_SUBMIT_ELIDE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Whether to include detailed wait-elision diagnostics in [`Submission::line`] (`LARP_SUBMIT_DIAG=1`).
fn diag_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_SUBMIT_DIAG")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
    })
}

/// Recent writes remembered per signal for transitive causal wait elision.
const RECENT_WRITES: usize = 4;

type SharedSignal = Arc<Mutex<Signal>>;

/// A GPU-written 64-bit word mirrored to title memory when its batch lands.
struct Mirror {
    address: u64,
    value: u64,
    serial: u64,
    signal: SharedSignal,
}

/// What goes out with the next call, and what is told of with the next signal.
#[derive(Default)]
struct Going {
    group: Vec<Option<ID3D12CommandList>>,
    ran: Vec<(usize, Vec<u64>)>,
    writes: Vec<Mirror>,
    notes: Vec<(u64, u32)>,
    held: Vec<Arc<ID3D12Fence>>,
    synced: [u64; QUEUES],
    words: HashMap<u64, SharedSignal>,
    to_signal: Vec<(Arc<ID3D12Fence>, u64)>,
    mapped_seen: u64,
    signalled: u64,
}

/// What happens when a queue has come to signal `n`.
struct Landing {
    n: u64,
    /// And how far the way back has to be: what was written for the processor is in its memory by then.
    back: u64,
    /// The pairs that are free again, and what was in them ([`Open::marks`]).
    ran: Vec<(usize, Vec<u64>)>,
    writes: Vec<Mirror>,
    notes: Vec<(u64, u32)>,
    _held: Vec<Arc<ID3D12Fence>>,
    word: Arc<Word>,
    value: u64,
}

/// One of the card's queues.
struct Card {
    queue: ID3D12CommandQueue,
    kind: usize,
    done: ID3D12Fence,
    going: Mutex<Going>,
    landing: Mutex<VecDeque<Landing>>,
}

/// Since the start.
#[derive(Default)]
pub(crate) struct Counts {
    ran: [AtomicU64; QUEUES],
    calls: [AtomicU64; QUEUES],
    signals: AtomicU64,
    /// Lists that never ran: the engine's began anew or was none of ours, or they are of the wrong kind for the queue.
    stale: AtomicU64,
    nowhere: AtomicU64,
    wrong: AtomicU64,
    /// Time in the queues' `ExecuteCommandLists`.
    microseconds: AtomicU64,
    /// The longest time from a list's beginning until the card was through with it, in microseconds, since the last line. (What lists use is given
    /// back some frames after its last use: they have to be through by then.)
    longest: AtomicU64,
    /// Lists that were begun anew when somebody wanted one, not ahead of that, and the microseconds that took.
    unready: AtomicU64,
    waited: AtomicU64,
    /// Wait-elision and batching counters.
    elided_dup: AtomicU64,
    elided_done: AtomicU64,
    elided_trans: AtomicU64,
    coalesced_flushes: AtomicU64,
    work_wakes: AtomicU64,
}

/// See the module.
pub(crate) struct Submission {
    device: ID3D12Device1,
    /// Who puts memory behind addresses our lists use: the queues wait for it.
    mapper: Arc<Mapper>,
    pairs: Mutex<Vec<Pair>>,
    /// Pairs nobody uses, by kind: as the card left them, and begun anew.
    free: [Mutex<Vec<usize>>; 2],
    ready: [Mutex<Vec<usize>>; 2],
    /// Whether there are more of the first kind since [`Self::make_ready`] looked.
    more: (Mutex<bool>, Condvar),
    cards: [Card; QUEUES],
    signals: Signals,
    pub(crate) counts: Counts,
}

impl Submission {
    /// `graphics`: the card's queue that runs the engine's graphics queue. Those for its compute queues are made here.
    pub(crate) fn new(device: &ID3D12Device, graphics: ID3D12CommandQueue, mapper: Arc<Mapper>) -> Result<Submission, String> {
        let card = |queue: ID3D12CommandQueue, kind| -> Result<Card, String> {
            // SAFETY: a plain creation.
            let done = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence for our lists"))?;
            Ok(Card { queue, kind, done, going: Mutex::default(), landing: Mutex::default() })
        };
        let compute = || {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: dispatches(), ..Default::default() };
            // SAFETY: a plain creation.
            card(unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for dispatches"))?, 1)
        };
        Ok(Submission {
            cards: [card(graphics, 0)?, compute()?, compute()?, compute()?, compute()?],
            device: device.cast().map_err(err("a device that waits for several fences"))?,
            mapper,
            pairs: Mutex::default(),
            free: Default::default(),
            ready: Default::default(),
            more: Default::default(),
            signals: Signals::new(device)?,
            counts: Counts::default(),
        })
    }

    /// The card's queue for one of the engine's.
    pub(crate) fn queue(&self, which: usize) -> &ID3D12CommandQueue {
        &self.cards[which].queue
    }

    /// The engine's queue `which` is given a list with this in it. (It may stay here until [`Self::sent`].)
    #[cfg(test)]
    pub(crate) fn go(&self, which: usize, orders: Vec<Order>) {
        let mut g = lock(&self.cards[which].going);
        self.go_orders(which, &mut g, orders);
    }

    /// Runs an entire engine ExecuteCommandLists array under one queue lock and flushes at the end.
    pub(crate) fn go_batch(&self, which: usize, batches: impl IntoIterator<Item = Vec<Order>>) {
        let mut g = lock(&self.cards[which].going);
        for orders in batches {
            self.go_orders(which, &mut g, orders);
        }
        self.flush(which, &mut g);
    }

    fn go_orders(&self, which: usize, g: &mut Going, orders: Vec<Order>) {
        let card = &self.cards[which];
        let elide = elide_on();
        for order in orders {
            match order {
                Order::Run(open) => {
                    let kind = {
                        let pair = &mut lock(&self.pairs)[open.number];
                        pair.sent = true;
                        pair.kind
                    };
                    match open.list.cast::<ID3D12CommandList>() {
                        Ok(list) if kind == card.kind => {
                            super::listing::ran(open.name, which);
                            labels::went("run", which, open.name, 0);
                            g.group.push(Some(list));
                            g.ran.push((open.number, open.marks));
                            self.counts.ran[which].fetch_add(1, Relaxed);
                            if let (Some(ferry), false) = (&self.mapper.ferry, open.behind.is_empty()) {
                                self.flush(which, g);
                                // (If that fails the device is gone, and the next call says it.)
                                let _ = ferry.goes(&self.mapper, &card.queue, &open.behind);
                            }
                        }
                        _ => self.lost(open, &self.counts.wrong),
                    }
                }
                Order::Wait { address, value } => {
                    let plan = self.signals.plan_wait(&mut g.words, which, address, value, &g.synced, elide);
                    match plan {
                        WaitPlan::Elided { kind, merge_vc } => {
                            if let Some(vc) = merge_vc {
                                merge_synced(&mut g.synced, &vc);
                            }
                            if !g.group.is_empty() {
                                self.counts.coalesced_flushes.fetch_add(1, Relaxed);
                            }
                            match kind {
                                ElideKind::Dup => self.counts.elided_dup.fetch_add(1, Relaxed),
                                ElideKind::Done => self.counts.elided_done.fetch_add(1, Relaxed),
                                ElideKind::Trans => self.counts.elided_trans.fetch_add(1, Relaxed),
                            };
                        }
                        WaitPlan::Wait { signal, fence, followed, merge_vc } => {
                            if let Some(vc) = merge_vc {
                                merge_synced(&mut g.synced, &vc);
                            }
                            self.flush(which, g);
                            labels::went("waits", which, address, value);
                            self.signals.execute_wait(&card.queue, address, value, signal, &fence, followed);
                            g.held.push(fence);
                        }
                        WaitPlan::None => {}
                    }
                }
                Order::Write { address, value } => {
                    self.flush(which, g);
                    g.synced[which] = g.synced[which].saturating_add(1);
                    let vc = g.synced;
                    labels::went("writes", which, address, value);
                    if let Some(mirror) = self.signals.write(&mut g.words, &card.queue, which, address, value, vc, &mut g.to_signal, &mut g.held) {
                        g.writes.push(mirror);
                    }
                }
                Order::Note { address, value } => g.notes.push((address, value)),
            }
        }
    }

    /// That was all of a call of the engine's: it goes out.
    #[cfg(test)]
    pub(crate) fn sent(&self, which: usize) {
        self.flush(which, &mut lock(&self.cards[which].going));
    }

    fn flush(&self, which: usize, g: &mut Going) {
        if g.group.is_empty() {
            return;
        }
        let queue = &self.cards[which].queue;
        let began = Instant::now();
        // (If that fails the device is gone, and the next call says it.)
        let _ = self.mapper.before_known(queue, &mut g.mapped_seen);
        if let Some(clock) = clock::running() {
            clock.hands(queue, g.ran[g.ran.len() - g.group.len()..].iter().map(|r| r.0));
        }
        // SAFETY: closed lists of the queue's kind, which nobody records into before the card is through with them.
        unsafe { queue.ExecuteCommandLists(&g.group) };
        labels::went("called", which, began.elapsed().as_micros() as u64, g.group.len() as u64);
        g.group.clear();
        self.counts.calls[which].fetch_add(1, Relaxed);
        self.counts.microseconds.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Lists, began.elapsed());
    }

    /// The engine wants `word` to say `value` when its queue has come so far: the end of a batch.
    pub(crate) fn signal(&self, which: usize, word: &Arc<Word>, value: u64) {
        let card = &self.cards[which];
        let mut g = lock(&card.going);
        self.flush(which, &mut g);
        g.signalled += 1;
        let n = g.signalled;
        labels::went("ends", which, word.address(), value);
        let ran = std::mem::take(&mut g.ran);
        let writes = std::mem::take(&mut g.writes);
        let notes = std::mem::take(&mut g.notes);
        let held = std::mem::take(&mut g.held);
        let back = self.mapper.ferry.as_ref().filter(|_| which == 0).map_or(0, Ferry::sent);
        lock(&card.landing).push_back(Landing { n, back, ran, writes, notes, _held: held, word: word.clone(), value });
        self.counts.signals.fetch_add(1, Relaxed);
        // SAFETY: the queue's own fence. (If it fails the device is gone, and the next call says it.)
        let _ = unsafe { card.queue.Signal(&card.done, n) };
    }

    /// The engine's processor wrote a word that a queue may wait for.
    #[cfg(test)]
    pub(crate) fn told(&self, address: u64, value: u64) {
        labels::went("told", 0, address, value);
        self.signals.told(&self.mapper, address, None, value);
    }

    /// Stores `value` to `word` and publishes it under the signal lock so wait planning cannot race the CPU write.
    pub(crate) fn told_word(&self, word: &AtomicU64, value: u64) {
        let address = word.as_ptr() as u64;
        labels::went("told", 0, address, value);
        self.signals.told(&self.mapper, address, Some(word), value);
    }

    /// Does what waited for the card, as far as it has come. How far that is.
    pub(crate) fn land(&self) -> [u64; QUEUES] {
        // SAFETY: plain queries. (A device that is gone says all ones: nothing of it matters any more.)
        let done = std::array::from_fn(|which| unsafe { self.cards[which].done.GetCompletedValue() });
        let back = self.back();
        // (Behind that: a batch that is through finds the words it wrote in memory before its own is.)
        self.signals.look();
        for (card, &done) in self.cards.iter().zip(&done) {
            loop {
                let l = {
                    let mut landing = lock(&card.landing);
                    if landing.front().is_none_or(|l| l.n > done || l.back > back) {
                        break;
                    }
                    landing.pop_front().expect("just seen")
                };
                if let Some(clock) = clock::running() {
                    for (pair, marks) in &l.ran {
                        clock.landed(card.kind, *pair, marks);
                    }
                }
                self.give_back_many(card.kind, &l.ran);
                // Flush GPU-written words before trailing 32-bit notes (which may patch upper halves) and before waking the engine.
                for m in &l.writes {
                    let now = word(m.address);
                    if now.is_none() {
                        self.signals.gone.fetch_add(1, Relaxed);
                    }
                    let should = lock(&m.signal).mirror(m.serial, m.value, now);
                    if should {
                        // SAFETY: memory of the title's with a word its queues use, confirmed mapped by `word()`.
                        unsafe { AtomicU64::from_ptr(m.address as *mut u64) }.store(m.value, Release);
                        labels::went("in memory", 0, m.address, m.value);
                    }
                }
                for &(address, value) in &l.notes {
                    if word(address & !7).is_some() {
                        // SAFETY: memory of the title's, which its card's queue was told to write.
                        unsafe { AtomicU32::from_ptr(address as *mut u32) }.store(value, Release);
                    }
                }
                labels::went("through", card.kind, l.word.address(), l.value);
                l.word.reached(l.value);
            }
        }
        done
    }

    /// How far the way back is ([`Ferry`]).
    fn back(&self) -> u64 {
        // SAFETY: a plain query.
        self.mapper.ferry.as_ref().map_or(u64::MAX, |f| unsafe { f.there.GetCompletedValue() })
    }

    /// Follows the queues until the process ends.
    pub(crate) fn work(&self) {
        // SAFETY: this thread's own. (The engine's threads wait for what it writes.)
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        let back = self.mapper.ferry.as_ref().map(|f| f.there.clone());
        let fences: Vec<Option<ID3D12Fence>> = self.cards.iter().map(|c| Some(c.done.clone())).chain(back.map(Some)).collect();
        let mut gone = false;
        loop {
            // (Asked before it lands: if it is further by then, that is one look too many.)
            let back = self.back();
            let done = self.land();
            if done.contains(&u64::MAX) {
                if !std::mem::replace(&mut gone, true) {
                    tracing::error!("PC renderer: the card's device is gone: nothing that was sent to it comes back");
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let next: Vec<u64> = done.into_iter().chain([back]).map(|d| d.saturating_add(1)).collect();
            // SAFETY: fences and an event that live as long as `self`; as many values as fences. (It is set at once if one is there by now.)
            let asked = unsafe {
                self.device.SetEventOnMultipleFenceCompletion(
                    fences.as_ptr(),
                    next.as_ptr(),
                    fences.len() as u32,
                    D3D12_MULTIPLE_FENCE_WAIT_FLAG_ANY,
                    self.signals.wake.0,
                )
            };
            let limit = if asked.is_err() || self.signals.any_late() { LOOK } else { INFINITE };
            // SAFETY: as above.
            unsafe { WaitForSingleObject(self.signals.wake.0, limit) };
            self.counts.work_wakes.fetch_add(1, Relaxed);
        }
    }

    /// Whether the card is through with every list that was begun before `when`, and none of those is still being written.
    pub(crate) fn through(&self, when: Instant) -> bool {
        lock(&self.pairs).iter().all(|p| !p.begun || p.since > when)
    }

    fn make(&self, kind: usize) -> Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList7), String> {
        let kind_of = [D3D12_COMMAND_LIST_TYPE_DIRECT, dispatches()][kind];
        // SAFETY: plain creations.
        unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind_of).map_err(err("memory for a list"))?;
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind_of, &allocator, None).map_err(err("a list"))?;
            Ok((allocator, list.cast().map_err(err("a list that knows barriers"))?))
        }
    }

    /// Makes lists ahead, and has the driver take the memory for all that one will hold: `fill` records as much, and that never runs. Intel's
    /// driver (32.0.101.9175) loses the card at times, at addresses of its own, when a list's memory grows while the card is at work. What a
    /// list has it keeps when it begins anew.
    pub(crate) fn make_ahead(&self, uncut: bool, fill: impl Fn(&ID3D12GraphicsCommandList7)) -> Result<(), String> {
        for (kind, count) in ahead_counts(uncut).into_iter().enumerate() {
            for _ in 0..count {
                let (allocator, list) = self.make(kind)?;
                fill(&list);
                // SAFETY: a list of ours, recorded on this thread.
                unsafe { list.Close() }.map_err(err("a list made ahead"))?;
                let mut pairs = lock(&self.pairs);
                pairs.push(Pair { allocator, list, kind, begun: false, sent: false, since: Instant::now() });
                lock(&self.free[kind]).push(pairs.len() - 1);
            }
        }
        Ok(())
    }

    fn give_back(&self, pair: usize) {
        let kind = {
            let pair = &mut lock(&self.pairs)[pair];
            (pair.begun, pair.sent) = (false, false);
            self.counts.longest.fetch_max(pair.since.elapsed().as_micros() as u64, Relaxed);
            pair.kind
        };
        lock(&self.free[kind]).push(pair);
        *lock(&self.more.0) = true;
        self.more.1.notify_one();
    }

    fn give_back_many(&self, kind: usize, ran: &[(usize, Vec<u64>)]) {
        if ran.is_empty() {
            return;
        }
        {
            let mut pairs = lock(&self.pairs);
            let mut max_us = 0u64;
            for &(idx, _) in ran {
                let p = &mut pairs[idx];
                (p.begun, p.sent) = (false, false);
                max_us = max_us.max(p.since.elapsed().as_micros() as u64);
            }
            self.counts.longest.fetch_max(max_us, Relaxed);
        }
        lock(&self.free[kind]).extend(ran.iter().map(|&(idx, _)| idx));
        *lock(&self.more.0) = true;
        self.more.1.notify_one();
    }

    /// Begins a pair anew that nobody uses.
    fn anew(&self, number: usize) -> Result<(), String> {
        let (allocator, list) = {
            let p = &lock(&self.pairs)[number];
            (p.allocator.clone(), p.list.clone())
        };
        // SAFETY: the card is through with them, and nobody else has them.
        unsafe {
            allocator.Reset().map_err(err("a list's memory again"))?;
            list.Reset(&allocator, None).map_err(err("a list again"))
        }
    }

    /// Begins those anew that are not, so far. `false`: the device is gone.
    pub(crate) fn all_ready(&self) -> bool {
        for (free, ready) in self.free.iter().zip(&self.ready) {
            loop {
                let Some(number) = lock(free).pop() else { break };
                if self.anew(number).is_err() {
                    // (Whoever wants one says what is wrong.)
                    lock(free).push(number);
                    return false;
                }
                lock(ready).push(number);
            }
        }
        true
    }

    /// Begins lists anew as soon as the card is through with them, until the process ends.
    pub(crate) fn make_ready(&self) {
        // SAFETY: this thread's own.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
        while self.all_ready() {
            let mut more = lock(&self.more.0);
            while !std::mem::take(&mut *more) {
                more = self.more.1.wait(more).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// A list of ours that will not run.
    fn lost(&self, open: Open, how: &AtomicU64) {
        how.fetch_add(1, Relaxed);
        // (Nothing was put there to be brought back.)
        open.behind.iter().filter_map(|c| c.room.as_ref()).for_each(|room| room.store(0, Release));
        self.give_back(open.number);
    }

    /// What the engine's list had in it when it began anew.
    pub(crate) fn forgotten(&self, orders: Vec<Order>) {
        for order in orders {
            if let Order::Run(open) = order {
                self.lost(open, &self.counts.stale);
            }
        }
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let all = |v: &[AtomicU64]| v.iter().map(|v| n(v).to_string()).collect::<Vec<_>>().join("+");
        let (open, oldest) = lock(&self.pairs).iter().filter(|p| p.begun).fold((0, Duration::ZERO), |(n, o), p| (n + 1, o.max(p.since.elapsed())));
        let mut made = [0; 2];
        lock(&self.pairs).iter().for_each(|p| made[p.kind] += 1);
        let diag = if diag_on() {
            format!(
                "; elided waits: {} dup + {} done + {} trans, {} coalesced flushes, {} wakes",
                n(&c.elided_dup),
                n(&c.elided_done),
                n(&c.elided_trans),
                n(&c.coalesced_flushes),
                n(&c.work_wakes),
            )
        } else {
            String::new()
        };
        format!(
            "lists: {} run in {} calls, on the graphics queue and the four compute queues; {:.1} ms in those calls; {} signals; {} lists made, {} begun anew only \
             when wanted, {:.1} ms; the card was \
             through with one {} ms after its beginning at the latest since the last line, {open} are begun now, the oldest {} ms ago; {} \
             never ran because the engine's list began anew, {} had none to run in, {} of the wrong kind; {}; the engine's threads waited for a queue {} times \
             (over at once + soon + woken + not woken), {:.0} ms asleep in all{diag}",
            all(&c.ran),
            all(&c.calls),
            n(&c.microseconds) as f64 / 1000.0,
            n(&c.signals),
            made.map(|n| n.to_string()).join("+"),
            n(&c.unready),
            n(&c.waited) as f64 / 1000.0,
            c.longest.swap(0, Relaxed) / 1000,
            oldest.as_millis(),
            n(&c.stale),
            n(&c.nowhere),
            n(&c.wrong),
            self.signals.line(),
            all(&WAITS),
            n(&SLEPT) as f64 / 1000.0,
        )
    }
}

impl Lists for Submission {
    fn through(&self, when: Instant) -> bool {
        Submission::through(self, when)
    }

    fn open(&self, compute: bool) -> Result<Open, String> {
        let kind = usize::from(compute);
        let ready = lock(&self.ready[kind]).pop();
        let number = match ready {
            Some(number) => Some(number),
            None => {
                let number = lock(&self.free[kind]).pop();
                if let Some(number) = number {
                    let began = Instant::now();
                    self.anew(number)?;
                    self.counts.unready.fetch_add(1, Relaxed);
                    self.counts.waited.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
                }
                number
            }
        };
        if let Some(number) = number {
            let p = &mut lock(&self.pairs)[number];
            (p.begun, p.since) = (true, Instant::now());
            return Ok(Open { list: p.list.clone(), number, name: 0, marks: Vec::new(), crumbs: Vec::new(), behind: Vec::new() });
        }
        let (allocator, list) = self.make(kind)?;
        let mut pairs = lock(&self.pairs);
        pairs.push(Pair { allocator, list: list.clone(), kind, begun: true, sent: false, since: Instant::now() });
        Ok(Open { list, number: pairs.len() - 1, name: 0, marks: Vec::new(), crumbs: Vec::new(), behind: Vec::new() })
    }

    fn send(&self, open: Open, token: usize) {
        // SAFETY: the list a context of the engine's has open.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Run(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn waste(&self, open: Open) {
        self.give_back(open.number);
    }

    fn still(&self, f: &mut dyn FnMut()) -> Result<(), [usize; 2]> {
        let began = Instant::now();
        loop {
            {
                // (Whoever begins a list needs these.)
                let pairs = lock(&self.pairs);
                let sent = pairs.iter().filter(|p| p.begun && p.sent).count();
                let unsent = pairs.iter().filter(|p| p.begun).count() - sent;
                if unsent + sent == 0 {
                    f();
                    return Ok(());
                }
                if began.elapsed() >= if unsent != 0 { UNSENT } else { THROUGH } {
                    return Err([unsent, sent]);
                }
            }
            // (The thread that follows the queues gives them back.)
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

/// An event, given back in the end.
struct Event(HANDLE);

// SAFETY: a handle of the process, for any of its threads.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: ours.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn merge_synced(dst: &mut [u64; QUEUES], src: &[u64; QUEUES]) {
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = (*d).max(s);
    }
}

#[derive(Clone, Copy)]
enum ElideKind {
    Dup,
    Done,
    Trans,
}

enum WaitPlan {
    Elided { kind: ElideKind, merge_vc: Option<[u64; QUEUES]> },
    Wait { signal: SharedSignal, fence: Arc<ID3D12Fence>, followed: bool, merge_vc: Option<[u64; QUEUES]> },
    None,
}

#[derive(Clone, Copy)]
enum Access {
    Wait,
    Write(u64),
    Told(u64),
}

/// Active monotonic lifetime of a word at an address.
struct Lifetime {
    fence: Arc<ID3D12Fence>,
    /// For a non-zero falling reset to `base`: waits `<= base` use this separate fence so they cannot rewind `fence`.
    reset: Option<(u64, Arc<ID3D12Fence>)>,
    /// Whether somebody signals the fence as the word is written: a queue, or [`Signals::told`].
    followed: bool,
    last: u64,
    waited: u64,
    /// Per-queue highest value already waited for or written in this lifetime.
    known: [Option<u64>; QUEUES],
    /// Recent `(value, writer_queue, writer_tick)` entries for transitive causal elision.
    recent_writes: [(u64, u8, u64); RECENT_WRITES],
    recent_next: usize,
    last_write_vc: Option<[u64; QUEUES]>,
}

impl Lifetime {
    fn new(fence: Arc<ID3D12Fence>, reset: Option<(u64, Arc<ID3D12Fence>)>) -> Lifetime {
        Lifetime {
            fence,
            reset,
            followed: false,
            last: 0,
            waited: 0,
            known: [None; QUEUES],
            recent_writes: [(0, 0, 0); RECENT_WRITES],
            recent_next: 0,
            last_write_vc: None,
        }
    }

    fn fence_for(&self, value: u64) -> &Arc<ID3D12Fence> {
        match &self.reset {
            Some((base, bf)) if value <= *base => bf,
            _ => &self.fence,
        }
    }
}

/// Prior lifetime fence that still had pending waits when the address was reset or reused.
struct Outstanding {
    fence: Arc<ID3D12Fence>,
    through: u64,
}

/// A word of the engine's, as the card has it, scoped to monotonic lifetimes (K02).
struct Signal {
    current: Lifetime,
    outstanding: Vec<Outstanding>,
    serial: u64,
    mirrored: u64,
    visible: Option<u64>,
}

impl Signal {
    fn new(fence: Arc<ID3D12Fence>) -> Signal {
        Signal { current: Lifetime::new(fence, None), outstanding: Vec::new(), serial: 0, mirrored: 0, visible: Some(0) }
    }

    /// Detects memory reuse (title memory fell below `visible` or unmapped) or a falling write/told, rotating the lifetime cleanly.
    fn refresh(&mut self, device: &ID3D12Device, access: Access, fell: &AtomicU64, read_now: impl FnOnce() -> Option<u64>) -> Option<bool> {
        let reused = self.visible.is_none_or(|min| min != 0 && read_now().is_none_or(|now| now < min));
        let falling_base = match access {
            Access::Write(v) | Access::Told(v) if v < self.current.last => {
                fell.fetch_add(1, Relaxed);
                Some(v)
            }
            _ => None,
        };
        if !reused && falling_base.is_none() {
            return Some(false);
        }
        // SAFETY: plain fence creation(s) on our live device.
        let fence = Arc::new(unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?);
        let reset = match falling_base {
            Some(base) if base > 0 => {
                let bf = Arc::new(unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?);
                Some((base, bf))
            }
            _ => None,
        };
        if self.current.waited > self.current.last {
            self.outstanding.push(Outstanding { fence: self.current.fence.clone(), through: self.current.waited });
        }
        self.current = Lifetime::new(fence, reset);
        if reused {
            self.mirrored = self.serial;
        }
        self.visible = Some(0);
        Some(true)
    }

    /// Records a write/told publication into `out` (to be signalled after dropping the word lock).
    /// Returns `(serial, newly_followed)`.
    fn publish(&mut self, value: u64, writer: Option<(usize, [u64; QUEUES])>, out: &mut Vec<(Arc<ID3D12Fence>, u64)>) -> (u64, bool) {
        out.clear();
        for o in self.outstanding.drain(..) {
            out.push((o.fence, o.through));
        }
        let prev = self.current.last;
        self.current.last = prev.max(value);
        let newly_followed = !std::mem::replace(&mut self.current.followed, true);
        if value != 0 {
            if let Some((base, ref bf)) = self.current.reset {
                if value <= base {
                    out.push((bf.clone(), value));
                } else {
                    if prev <= base {
                        out.push((bf.clone(), base));
                    }
                    out.push((self.current.fence.clone(), value));
                }
            } else {
                out.push((self.current.fence.clone(), value));
            }
        }
        if let Some((which, vc)) = writer {
            let is_reset_base = self.current.reset.as_ref().is_some_and(|(b, _)| value == *b);
            if value > prev && !is_reset_base {
                self.current.known[which] = Some(self.current.known[which].map_or(value, |k| k.max(value)));
                let slot = self.current.recent_next;
                self.current.recent_writes[slot] = (value, which as u8, vc[which]);
                self.current.recent_next = (slot + 1) % RECENT_WRITES;
                self.current.last_write_vc = Some(vc);
            } else {
                self.current.last_write_vc = None;
            }
        } else {
            self.current.last_write_vc = None;
        }
        self.serial += 1;
        (self.serial, newly_followed)
    }

    /// Checks whether a batched GPU write's CPU mirror is still valid to store to title memory.
    fn mirror(&mut self, serial: u64, value: u64, now: Option<u64>) -> bool {
        if serial <= self.mirrored {
            return false;
        }
        let Some(now) = now else {
            self.mirrored = self.serial;
            self.visible = None;
            return false;
        };
        if self.visible.is_some_and(|min| now < min) {
            self.mirrored = self.serial;
            self.visible = None;
            return false;
        }
        self.visible = Some(self.visible.map_or(value, |v| v.max(value)));
        true
    }
}

/// An unfollowed word waited for by a queue whose memory is polled until it reaches `value`.
struct Late {
    address: u64,
    value: u64,
    fence: Arc<ID3D12Fence>,
    signal: SharedSignal,
}

/// The words the engine's queues wait for each other with, by address.
struct Signals {
    device: ID3D12Device,
    all: Mutex<HashMap<u64, SharedSignal>>,
    late: Mutex<Vec<Late>>,
    any: AtomicBool,
    wake: Event,
    waits: AtomicU64,
    writes: AtomicU64,
    told: AtomicU64,
    /// Waits for words nobody was seen to write; writes of less than was there; words whose memory was gone.
    strange: AtomicU64,
    fell: AtomicU64,
    gone: AtomicU64,
}

impl Signals {
    fn new(device: &ID3D12Device) -> Result<Signals, String> {
        // SAFETY: a plain creation.
        let wake = Event(unsafe { CreateEventW(None, false, false, None) }.map_err(err("an event for our lists"))?);
        Ok(Signals {
            device: device.clone(),
            all: Mutex::default(),
            late: Mutex::default(),
            any: AtomicBool::new(false),
            wake,
            waits: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            told: AtomicU64::new(0),
            strange: AtomicU64::new(0),
            fell: AtomicU64::new(0),
            gone: AtomicU64::new(0),
        })
    }

    /// Looks up or creates the per-address signal, caching the handle in the queue's local lookup map.
    fn lookup(&self, cache: Option<&mut HashMap<u64, SharedSignal>>, address: u64) -> Option<SharedSignal> {
        if let Some(map) = cache.as_ref()
            && let Some(s) = map.get(&address)
        {
            return Some(s.clone());
        }
        let shared = {
            let mut all = lock(&self.all);
            match all.entry(address) {
                std::collections::hash_map::Entry::Occupied(e) => e.get().clone(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    // SAFETY: a plain creation. (If it fails the device is gone, and the next call says it.)
                    let fence = Arc::new(unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?);
                    e.insert(Arc::new(Mutex::new(Signal::new(fence)))).clone()
                }
            }
        };
        if let Some(map) = cache {
            map.insert(address, shared.clone());
        }
        Some(shared)
    }

    fn plan_wait(
        &self,
        cache: &mut HashMap<u64, SharedSignal>,
        which: usize,
        address: u64,
        value: u64,
        synced: &[u64; QUEUES],
        elide: bool,
    ) -> WaitPlan {
        let Some(signal) = self.lookup(Some(cache), address) else { return WaitPlan::None };
        let mut s = lock(&signal);
        if s.refresh(&self.device, Access::Wait, &self.fell, || word(address)).is_none() {
            return WaitPlan::None;
        }
        let merge_vc = if value == s.current.last { s.current.last_write_vc } else { None };
        if elide {
            if value == 0 {
                return WaitPlan::Elided { kind: ElideKind::Done, merge_vc };
            }
            if s.current.known[which].is_some_and(|k| k >= value) {
                return WaitPlan::Elided { kind: ElideKind::Dup, merge_vc };
            }
            if s.current.recent_writes.iter().any(|&(w_val, w_q, w_tick)| w_tick > 0 && w_val >= value && synced[w_q as usize] >= w_tick) {
                s.current.known[which] = Some(s.current.known[which].map_or(value, |k| k.max(value)));
                return WaitPlan::Elided { kind: ElideKind::Trans, merge_vc };
            }
            if s.current.followed {
                let fence = s.current.fence_for(value);
                // SAFETY: plain query; reject `u64::MAX` device-removal sentinel.
                let completed = unsafe { fence.GetCompletedValue() };
                if completed != u64::MAX && completed >= value {
                    s.current.known[which] = Some(s.current.known[which].map_or(value, |k| k.max(value)));
                    return WaitPlan::Elided { kind: ElideKind::Done, merge_vc };
                }
            }
        }
        let fence = s.current.fence_for(value).clone();
        let followed = s.current.followed;
        s.current.waited = s.current.waited.max(value);
        s.current.known[which] = Some(s.current.known[which].map_or(value, |k| k.max(value)));
        drop(s);
        WaitPlan::Wait { signal, fence, followed, merge_vc }
    }

    fn execute_wait(&self, queue: &ID3D12CommandQueue, address: u64, value: u64, signal: SharedSignal, fence: &Arc<ID3D12Fence>, followed: bool) {
        self.waits.fetch_add(1, Relaxed);
        // SAFETY: fence lives as long as `Going`/`Landing` hold it, and a plain query.
        let there = unsafe {
            let _ = queue.Wait(fence.as_ref(), value);
            let c = fence.GetCompletedValue();
            c != u64::MAX && c >= value
        };
        if !followed && !there {
            self.strange.fetch_add(1, Relaxed);
            self.is_late(Late { address, value, fence: fence.clone(), signal });
        }
    }

    fn write(
        &self,
        cache: &mut HashMap<u64, SharedSignal>,
        queue: &ID3D12CommandQueue,
        which: usize,
        address: u64,
        value: u64,
        vc: [u64; QUEUES],
        to_signal: &mut Vec<(Arc<ID3D12Fence>, u64)>,
        held: &mut Vec<Arc<ID3D12Fence>>,
    ) -> Option<Mirror> {
        self.writes.fetch_add(1, Relaxed);
        let signal = self.lookup(Some(cache), address)?;
        let (serial, newly_followed) = {
            let mut s = lock(&signal);
            s.refresh(&self.device, Access::Write(value), &self.fell, || word(address))?;
            s.publish(value, Some((which, vc)), to_signal)
        };
        if newly_followed {
            let mut late = lock(&self.late);
            late.retain(|l| l.address != address);
            self.any.store(!late.is_empty(), Release);
        }
        for (fence, n) in to_signal.drain(..) {
            // SAFETY: fence is pushed to `held` until the batch lands.
            let _ = unsafe { queue.Signal(fence.as_ref(), n) };
            held.push(fence);
        }
        Some(Mirror { address, value, serial, signal })
    }

    fn told(&self, mapper: &Mapper, address: u64, store_word: Option<&AtomicU64>, value: u64) {
        self.told.fetch_add(1, Relaxed);
        let Some(signal) = self.lookup(None, address) else { return };
        let mut to_signal = Vec::new();
        let newly_followed = {
            let mut s = lock(&signal);
            if s.refresh(&self.device, Access::Told(value), &self.fell, || word(address)).is_none() {
                return;
            }
            if let Some(w) = store_word {
                w.store(value, Release);
            }
            s.visible = Some(s.visible.map_or(value, |v| v.max(value)));
            s.publish(value, None, &mut to_signal).1
        };
        if newly_followed {
            let mut late = lock(&self.late);
            late.retain(|l| l.address != address);
            self.any.store(!late.is_empty(), Release);
        }
        for (fence, n) in to_signal {
            // (A list that waits for the word is sent already, and is to find what the processor wrote before it: so that is said behind it, where the card
            // fetches it.)
            if mapper.signals(fence.as_ref(), n) {
                continue;
            }
            // SAFETY: fence is owned here.
            let _ = unsafe { fence.Signal(n) };
        }
    }

    fn is_late(&self, l: Late) {
        lock(&self.late).push(l);
        if !self.any.swap(true, Release) {
            // SAFETY: ours.
            let _ = unsafe { SetEvent(self.wake.0) };
        }
    }

    fn any_late(&self) -> bool {
        self.any.load(Acquire)
    }

    /// Lets fences of unfollowed words catch up to memory.
    fn look(&self) {
        if !self.any_late() {
            return;
        }
        let mut late = lock(&self.late);
        late.retain(|l| {
            let Some(now) = word(l.address) else {
                self.gone.fetch_add(1, Relaxed);
                return false;
            };
            let s = lock(&l.signal);
            if s.current.followed || !Arc::ptr_eq(&l.fence, &s.current.fence) {
                return false;
            }
            if now >= l.value {
                // SAFETY: nobody else signals it while `!followed` and `ptr_eq` hold under `l.signal`.
                let _ = unsafe { l.fence.Signal(now) };
            }
            now < l.value
        });
        self.any.store(!late.is_empty(), Release);
    }

    fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "{} words between the queues: {} waits, {} writes of the card's, {} of the processor's; {} waits for one nobody was seen to write, {} \
             writes of less than was there, {} words whose memory was gone",
            lock(&self.all).len(),
            n(&self.waits),
            n(&self.writes),
            n(&self.told),
            n(&self.strange),
            n(&self.fell),
            n(&self.gone),
        )
    }
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;

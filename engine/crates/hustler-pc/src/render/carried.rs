//! What the processor writes for the card, fetched by the card itself ([`Mapper`](super::mapper::Mapper) sends it).
//!
//! The renderer writes the card's memory in place (`docs/PC_RENDER.md`, "Memory"), which is right for a card in a slot. Behind a cable (an eGPU) the
//! processor writes that memory at 0.8 GiB a second, however many threads do, while the card fetches from the PC's memory at 3 GiB a second and
//! nobody waits for it. A frame of a city street has some 33 MiB of buffers: 40 ms of writing, or 10 ms beside everything else.
//!
//! So there the bytes go into a ring in the PC's memory, and the copy is asked for on the queue that puts memory behind the card's addresses: in the
//! order they were written, and lists that are submitted later wait for it as they do for the memory.
//!
//! And most of them are the same as the frame before (nine of ten): the cable is what the card waits for then, whatever the size of the picture. So a page
//! goes only if it holds something else than when it last went ([`Lines`], `Space::write_again`).
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::space::buffer_desc;
use crate::d3d::err;

/// What may be on its way at a time. (Two frames of a street; while a place loads whoever writes waits for the card.)
const ROOM: u64 = 128 << 20;
/// The same for the way back ([`Ferry`]), in the card's memory: four frames of a street.
const BACK: u64 = 48 << 20;
/// The most that goes in one piece.
pub(super) const PIECE: u64 = 4 << 20;
/// Below this many bytes a second the processor does not write the card's memory itself. (A card in a slot of four lanes takes 5 GiB.)
const SLOW: f64 = 2.0 * (1u64 << 30) as f64;

/// Bytes on their way.
pub(super) struct Copy {
    pub(super) to: ID3D12Resource,
    pub(super) at: u64,
    pub(super) from: ID3D12Resource,
    pub(super) off: u64,
    pub(super) len: u64,
    /// Is given the value of the fence behind the copy: then the room in the ring is free. (None: the bytes stay where they are.)
    pub(super) room: Option<Arc<AtomicU64>>,
    /// It takes what those before it brought ([`Twins`]).
    pub(super) after: bool,
}

#[derive(Default)]
struct Ring {
    head: u64,
    tail: u64,
    /// Where each piece ends, and the value behind which it is free. ([`u64::MAX`]: it is not sent yet.)
    out: VecDeque<(u64, Arc<AtomicU64>)>,
}

/// Memory of the PC's the card fetches from, and lists that say so.
pub(super) struct Carrier {
    device: ID3D12Device,
    whole: ID3D12Resource,
    cpu: usize,
    size: u64,
    ring: Mutex<Ring>,
    lists: Mutex<Vec<(u64, ID3D12CommandAllocator, ID3D12GraphicsCommandList7)>>,
    pub(super) copies: AtomicU64,
    pub(super) bytes: AtomicU64,
    pub(super) calls: AtomicU64,
    pub(super) waited: AtomicU64,
}

// SAFETY: D3D12 objects are free-threaded; a list is used by who took it out of the books.
unsafe impl Send for Carrier {}
// SAFETY: as above.
unsafe impl Sync for Carrier {}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn mapped(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, bytes: u64) -> Result<(ID3D12Resource, usize), String> {
    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let state = if kind == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COMMON };
    let (mut whole, mut cpu): (Option<ID3D12Resource>, _) = (None, std::ptr::null_mut());
    // SAFETY: a plain creation, mapped as long as it lives.
    unsafe {
        let desc = buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE);
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut whole).map_err(err("memory the card fetches from"))?;
        let whole = whole.ok_or("no memory the card fetches from")?;
        whole.Map(0, None, Some(&mut cpu)).map_err(err("its mapping"))?;
        Ok((whole, cpu as usize))
    }
}

/// Whether the processor writes this card's memory so slowly that the card is to fetch the bytes itself: measured once, in some milliseconds.
/// `LARP_PC_RENDER_CARRIED=1` or `0` says it instead.
pub(super) fn wanted(device: &ID3D12Device) -> bool {
    static SAID: OnceLock<bool> = OnceLock::new();
    *SAID.get_or_init(|| {
        const BYTES: usize = 4 << 20;
        let given = std::env::var("LARP_PC_RENDER_CARRIED").ok();
        match given.as_deref().map(str::trim) {
            Some("0") => return false,
            Some("1") => return true,
            _ => {}
        }
        let Ok((_card, to)) = mapped(device, D3D12_HEAP_TYPE_GPU_UPLOAD, BYTES as u64) else { return false };
        let from = vec![1u8; BYTES];
        // (The best of three: another program may be at work.)
        let rate = (0..3).fold(0f64, |best, _| {
            let began = Instant::now();
            // SAFETY: both are that long.
            unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), to as *mut u8, BYTES) };
            best.max(BYTES as f64 / began.elapsed().as_secs_f64())
        });
        let slow = rate < SLOW;
        let gib = rate / f64::from(1 << 30);
        tracing::info!("PC renderer: the processor writes the card's memory at {gib:.2} GiB a second: {}", if slow { "the card fetches buffers itself" } else { "in place" });
        slow
    })
}

impl Carrier {
    pub(super) fn new(device: &ID3D12Device) -> Result<Carrier, String> {
        let (whole, cpu) = mapped(device, D3D12_HEAP_TYPE_UPLOAD, ROOM)?;
        Ok(Self::with(device, whole, cpu, ROOM))
    }

    /// Over a buffer of `size` bytes. `cpu`: where the processor writes it.
    fn with(device: &ID3D12Device, whole: ID3D12Resource, cpu: usize, size: u64) -> Carrier {
        let none = || AtomicU64::new(0);
        Carrier { device: device.clone(), whole, cpu, size, ring: Mutex::default(), lists: Mutex::default(), copies: none(), bytes: none(), calls: none(), waited: none() }
    }

    /// Room for `len` bytes, at most [`PIECE`], once the card is through with what lay there: its place, and what is to be given the fence's value.
    /// `None`: there is none yet.
    fn room(&self, len: u64, done: u64) -> Option<(u64, Arc<AtomicU64>)> {
        let mut r = locked(&self.ring);
        while r.out.front().is_some_and(|(_, value)| value.load(Acquire) <= done) {
            r.tail = r.out.pop_front().expect("just seen").0;
        }
        let len = len.next_multiple_of(64);
        // (A piece lies in a row: at the ring's end it begins anew.)
        let size = self.size;
        let at = if r.head % size + len > size { r.head.next_multiple_of(size) } else { r.head };
        if at + len - r.tail > size {
            return None;
        }
        r.head = at + len;
        let value = Arc::new(AtomicU64::new(u64::MAX));
        r.out.push_back((at + len, value.clone()));
        Some((at % size, value))
    }

    /// Takes the bytes at `from`, and says how to bring them to `at` in `to`. `None`: there is no room until the card is further ([`Self::room`]).
    ///
    /// # Safety
    /// `from` is readable for `len` bytes, at most [`PIECE`].
    pub(super) unsafe fn take(&self, to: &ID3D12Resource, at: u64, from: *const u8, len: u64, done: u64) -> Option<Copy> {
        let (off, room) = self.room(len, done)?;
        // SAFETY: the caller's; the room is ours alone, and mapped.
        unsafe { std::ptr::copy_nonoverlapping(from, (self.cpu + off as usize) as *mut u8, len as usize) };
        Some(Copy { to: to.clone(), at, from: self.whole.clone(), off, len, room: Some(room), after: false })
    }

    /// Asks the queue for the copies, one behind the other where they overlap. `value`: what the fence is given behind them; `done`: how far it is.
    pub(super) fn send(&self, queue: &ID3D12CommandQueue, copies: &[Copy], value: u64, done: u64) -> Result<(), String> {
        let kept = {
            let mut lists = locked(&self.lists);
            let free = lists.iter().position(|(of, ..)| *of <= done);
            free.map(|n| lists.swap_remove(n))
        };
        // SAFETY: a list of ours that the card is through with, and copies inside buffers that live until then (the books hold them that long).
        unsafe {
            let (memory, list) = match kept {
                Some((_, memory, list)) => {
                    memory.Reset().map_err(err("a list for copies"))?;
                    list.Reset(&memory, None).map_err(err("a list for copies"))?;
                    (memory, list)
                }
                None => {
                    let memory: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY).map_err(err("a list for copies"))?;
                    let list = self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &memory, None).map_err(err("a list for copies"))?;
                    (memory, list)
                }
            };
            let after = D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_COPY,
                SyncAfter: D3D12_BARRIER_SYNC_COPY,
                AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
                AccessAfter: D3D12_BARRIER_ACCESS_COPY_DEST | D3D12_BARRIER_ACCESS_COPY_SOURCE,
            };
            let overlap = overlap(copies.iter().map(|c| (c.to.as_raw() as usize, c.at, c.len)).collect());
            for c in copies {
                if overlap || c.after {
                    list.Barrier(&[D3D12_BARRIER_GROUP {
                        Type: D3D12_BARRIER_TYPE_GLOBAL,
                        NumBarriers: 1,
                        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &raw const after },
                    }]);
                }
                list.CopyBufferRegion(&c.to, c.at, &c.from, c.off, c.len);
            }
            list.Close().map_err(err("a list for copies"))?;
            queue.ExecuteCommandLists(&[Some(list.cast().map_err(err("a list for copies"))?)]);
            locked(&self.lists).push((value, memory, list));
        }
        copies.iter().filter_map(|c| c.room.as_ref()).for_each(|room| room.store(value, Release));
        self.calls.fetch_add(1, Relaxed);
        self.copies.fetch_add(copies.len() as u64, Relaxed);
        self.bytes.fetch_add(copies.iter().filter(|c| !c.after).map(|c| c.len).sum(), Relaxed);
        Ok(())
    }
}

/// The way back: rows of textures the card wrote, for the title's processor ([`Recorder::rows_in_place`](super::recorder::Recorder::rows_in_place)).
///
/// A frame of a street has 9 MiB of them. Copied straight into the PC's memory by the frame's last list they held the graphics queue for 3 ms behind a
/// cable, and all it did was wait. So that list puts them into a ring on the card, and a queue for copies brings them from there while the graphics queue
/// goes on. The engine is told that its batch is through when they are there too ([`super::submit`]).
pub(super) struct Ferry {
    queue: ID3D12CommandQueue,
    carrier: Carrier,
    /// How far the graphics queue is, for this one to wait for; and how far this one is.
    meet: ID3D12Fence,
    pub(super) there: ID3D12Fence,
    sent: AtomicU64,
}

impl Ferry {
    pub(super) fn new(device: &ID3D12Device) -> Result<Ferry, String> {
        let whole = super::rays::own_buffer(device, BACK)?;
        // SAFETY: plain creations.
        unsafe {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() };
            Ok(Ferry {
                queue: device.CreateCommandQueue(&desc).map_err(err("the queue for the way back"))?,
                carrier: Carrier::with(device, whole, 0, BACK),
                meet: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("a fence for the way back"))?,
                there: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("a fence for the way back"))?,
                sent: AtomicU64::new(0),
            })
        }
    }

    /// Room on the card for `len` bytes that go to `at` in `to` once the list that writes them has run ([`Self::goes`]). `None`: there is none now.
    pub(super) fn takes(&self, to: &ID3D12Resource, at: u64, len: u64) -> Option<Copy> {
        // SAFETY: a plain query.
        let done = unsafe { self.there.GetCompletedValue() };
        // (Rows of textures begin on 512 bytes.)
        let (off, room) = self.carrier.room(len.next_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT)), done)?;
        Some(Copy { to: to.clone(), at, from: self.carrier.whole.clone(), off, len, room: Some(room), after: false })
    }

    /// They go when what `behind` was given so far is done. (By one thread at a time.)
    pub(super) fn goes(&self, mapper: &super::mapper::Mapper, behind: &ID3D12CommandQueue, copies: &[Copy]) -> Result<(), String> {
        let n = self.sent.load(Relaxed) + 1;
        // SAFETY: queues and fences of one device.
        unsafe {
            behind.Signal(&self.meet, n).map_err(err("the way back"))?;
            self.queue.Wait(&self.meet, n).map_err(err("the way back"))?;
            mapper.before(&self.queue)?;
            self.carrier.send(&self.queue, copies, n, self.there.GetCompletedValue())?;
            self.queue.Signal(&self.there, n).map_err(err("the way back"))?;
        }
        self.sent.store(n, Release);
        Ok(())
    }

    /// What `there` says when all is there that went so far.
    pub(super) fn sent(&self) -> u64 {
        self.sent.load(Acquire)
    }

    pub(super) fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!("; brought back beside the frames: {} MiB in {} copies and {} lists", n(&self.carrier.bytes) >> 20, n(&self.carrier.copies), n(&self.carrier.calls))
    }
}

/// What pages are told apart by ([`mark`]).
pub(super) const PAGE: usize = 4096;

/// A number for what is in a page: another one, but once in 2^64 pages, if anything in it is another.
///
/// # Safety
/// `at` is readable for [`PAGE`] bytes. (That somebody writes to it meanwhile makes it any number.)
pub(super) unsafe fn mark(at: *const u8) -> u64 {
    const BY: [u64; 4] = [0xa076_1d64_78bd_642f, 0xe703_7ed1_a0b4_28db, 0x8ebc_6af0_9c88_c6e3, 0x5899_65cc_7537_4cc3];
    let fold = |a: u64, b: u64| {
        let all = u128::from(a) * u128::from(b);
        all as u64 ^ (all >> 64) as u64
    };
    let mut lanes = BY;
    for line in (0..PAGE).step_by(64) {
        for (i, lane) in lanes.iter_mut().enumerate() {
            // SAFETY: the caller's.
            let (a, b) = unsafe { (at.add(line + 16 * i).cast::<u64>().read_unaligned(), at.add(line + 16 * i + 8).cast::<u64>().read_unaligned()) };
            *lane = fold(a ^ BY[i], b ^ *lane);
        }
    }
    // (0 stands for a page nobody knows.)
    lanes.into_iter().fold(PAGE as u64, |all, lane| fold(all ^ BY[1], lane ^ BY[2])).max(1)
}

/// Every so many times a page is sent though it is the same. (The card fetches what is there when its turn comes, which may be what somebody just wrote
/// and took back before he was done: that is gone again after a second or two.)
pub(super) const ANYWAY: u64 = 61;

/// Memory with a copy on the card ([`super::cached`]): what of it the card is to fetch, and what it has.
pub(super) struct Lines {
    own: (ID3D12Resource, u64),
    card: (ID3D12Resource, u64),
    /// What is to go: where it begins, and where it ends.
    pieces: Mutex<Vec<(u64, u64)>>,
    /// For each page what was in it when it was last sent as a whole ([`mark`]); any other number once somebody sent a part of it.
    marks: Box<[AtomicU64]>,
    some: AtomicBool,
    said: AtomicU64,
    pub(super) same: AtomicU64,
}

impl Lines {
    /// Buffers with the memory of both, and where it begins there: `len` bytes, whole pages of nought.
    pub(super) fn new(own: (ID3D12Resource, u64), card: (ID3D12Resource, u64), len: usize) -> Lines {
        let marks = (0..len / PAGE).map(|_| AtomicU64::new(0)).collect();
        Lines { own, card, pieces: Mutex::default(), marks, some: AtomicBool::new(false), said: AtomicU64::new(0), same: AtomicU64::new(0) }
    }

    /// Somebody is done with `n` bytes at `off`. Whether they are the first that are to go. `lasting`: they are said to be done each frame, whether they
    /// changed or not, and only the processor writes them. (Into the frame heaps the card writes too, over a nought that is there anew each time: with the
    /// same bytes kept back there the picture was full of green and purple.)
    ///
    /// # Safety
    /// The memory begins at `base` for the processor, and they are inside.
    pub(super) unsafe fn says(&self, base: usize, off: usize, n: usize, lasting: bool) -> bool {
        let turn = self.said.fetch_add(1, Relaxed);
        for page in off / PAGE..=(off + n - 1) / PAGE {
            let (from, to) = (off.max(page * PAGE), (off + n).min((page + 1) * PAGE));
            let known = &self.marks[page];
            if lasting && to - from == PAGE {
                let before = known.load(SeqCst);
                // SAFETY: the caller's.
                let now = unsafe { mark((base + from) as *const u8) };
                if now == before && !(page as u64 + turn).is_multiple_of(ANYWAY) {
                    self.same.fetch_add(PAGE as u64, Relaxed);
                    continue;
                }
                // (If somebody was done with a part meanwhile, nobody knows what the card will have.)
                _ = known.compare_exchange(before, now, SeqCst, SeqCst);
            } else {
                known.fetch_add(1, SeqCst);
            }
            locked(&self.pieces).push((from as u64, to as u64));
        }
        !self.some.swap(true, SeqCst)
    }

    pub(super) fn some(&self) -> bool {
        self.some.load(SeqCst)
    }

    /// Whether there are some; what is said from now on counts anew.
    pub(super) fn begins(&self) -> bool {
        self.some.swap(false, SeqCst)
    }

    /// The copies that bring over what is to go: these bytes and no other, for the card may have written to the ones beside them.
    pub(super) fn take(&self) -> Vec<Copy> {
        let mut pieces = std::mem::take(&mut *locked(&self.pieces));
        pieces.sort_unstable();
        let mut all: Vec<(u64, u64)> = Vec::new();
        for (from, to) in pieces {
            match all.last_mut() {
                Some((_, end)) if from <= *end => *end = to.max(*end),
                _ => all.push((from, to)),
            }
        }
        let ((own, a), (card, b)) = (&self.own, &self.card);
        all.into_iter().map(|(from, to)| Copy { to: card.clone(), at: b + from, from: own.clone(), off: a + from, len: to - from, room: None, after: false }).collect()
    }
}

/// The card's own copies of buffers that the processor writes as a whole each frame while the card may write into them too: a street has 10 MiB of them a
/// frame, and nineteen of twenty pages hold what they held before. What the card wrote has to go, so the whole is written; but from here, and only the pages
/// that changed come over the cable.
#[derive(Default)]
pub(super) struct Twins {
    whole: Option<ID3D12Resource>,
    head: u64,
    /// By address and length: where the copy begins, and what is in each of its pages ([`mark`]).
    places: HashMap<(u64, u64), (u64, Vec<u64>)>,
    /// Those that were written once so far.
    once: HashSet<(u64, u64)>,
}

impl Twins {
    /// (Three times what a street has.)
    const ROOM: u64 = 64 << 20;
    /// Shorter ones are not worth the look.
    pub(super) const LEAST: u64 = 64 << 10;

    /// Brings over what of these bytes the copy of (`address`, `len`) does not have yet: the buffer it lies in, and where. `None`: there is no copy. They
    /// get one the second time; and the copy is to be read before anybody else is in here.
    ///
    /// # Safety
    /// `from` is readable for `len` bytes.
    pub(super) unsafe fn brought(&mut self, device: &ID3D12Device, mapper: &super::mapper::Mapper, (address, len): (u64, u64), from: *const u8) -> Result<Option<(ID3D12Resource, u64)>, String> {
        let key = (address, len);
        if !(Self::LEAST..=Self::ROOM / 4).contains(&len) {
            return Ok(None);
        }
        if !self.places.contains_key(&key) {
            if self.once.insert(key) {
                if self.once.len() > 4096 {
                    self.once.clear();
                }
                return Ok(None);
            }
            if self.whole.is_none() {
                self.whole = super::rays::own_buffer(device, Self::ROOM).ok();
            }
            let room = len.next_multiple_of(PAGE as u64);
            if self.head + room > Self::ROOM {
                // (All begin anew. What reads the old ones is with the queue already: whoever writes says so at once.)
                self.places.clear();
                self.head = 0;
            }
            self.places.insert(key, (self.head, vec![0; len as usize / PAGE]));
            self.head += room;
            self.once.remove(&key);
        }
        let (Some(whole), Some((at, marks))) = (self.whole.clone(), self.places.get_mut(&key)) else { return Ok(None) };
        let mut goes: Vec<(usize, usize)> = Vec::new();
        for (n, known) in marks.iter_mut().enumerate() {
            // SAFETY: the caller's.
            let now = unsafe { mark(from.add(n * PAGE)) };
            if std::mem::replace(known, now) != now {
                match goes.last_mut() {
                    Some((_, end)) if *end == n * PAGE => *end += PAGE,
                    _ => goes.push((n * PAGE, (n + 1) * PAGE)),
                }
            }
        }
        // (What is less than a page at the end always goes.)
        goes.push((len as usize / PAGE * PAGE, len as usize));
        for (a, b) in goes.into_iter().filter(|(a, b)| a < b) {
            // SAFETY: the caller's.
            unsafe { mapper.carry(&whole, *at + a as u64, from.add(a), (b - a) as u64)? };
        }
        Ok(Some((whole, *at)))
    }
}

/// Whether two of these stretches (whose, from, how long) share a byte.
fn overlap(mut all: Vec<(usize, u64, u64)>) -> bool {
    all.sort_unstable();
    all.windows(2).any(|w| w[0].0 == w[1].0 && w[0].1 + w[0].2 > w[1].1)
}

#[cfg(test)]
mod tests {
    use super::super::mapper::Mapper;
    use super::super::testgpu::{Gpu, committed};
    use super::*;

    #[test]
    fn stretches_that_share_a_byte_are_found() {
        assert!(!overlap(vec![(1, 4, 4), (2, 0, 8), (1, 0, 4), (1, 8, 1)]));
        assert!(overlap(vec![(1, 4, 4), (2, 0, 8), (1, 0, 5)]));
    }

    #[test]
    fn only_what_changed_goes_and_nothing_beside_it() {
        let Some(gpu) = Gpu::get() else { return };
        let mapper = Mapper::with(&gpu.device, true).unwrap();
        const LEN: usize = 64 * PAGE;
        let card = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, LEN as u64, D3D12_RESOURCE_FLAG_NONE);
        // (Behind something else, to see that the places are right.)
        let (own, cpu) = mapped(&gpu.device, D3D12_HEAP_TYPE_UPLOAD, (LEN + PAGE) as u64).unwrap();
        let base = cpu + PAGE;
        mapper.copied(Lines::new((own.clone(), PAGE as u64), (card.clone(), 0), LEN));
        // SAFETY: inside the mapped memory.
        let put = |at: usize, word: u32| unsafe { ((base + at) as *mut u32).write(word) };
        let says = |at, n| unsafe { mapper.says(base, at, n, true) };
        let here = |at: usize| {
            mapper.settle();
            gpu.read_buffer(&card, at as u64, 4)[0]
        };
        put(100, 7);
        put(LEN - 4, 8);
        says(0, LEN);
        assert_eq!((here(100), here(LEN - 4)), (7, 8));
        // One page of all is another; of a stretch only its bytes go, and what nobody spoke of stays.
        (put(5 * PAGE, 9), put(20 * PAGE + 2048, 10));
        says(5 * PAGE + 64, 64);
        assert_eq!((here(5 * PAGE), here(20 * PAGE + 2048)), (0, 0));
        says(0, LEN);
        assert_eq!((here(5 * PAGE), here(20 * PAGE + 2048)), (9, 10));
        // Where the card writes too, all of it goes.
        gpu.run(|list| unsafe { list.CopyBufferRegion(&card, 40 * PAGE as u64, &card, 5 * PAGE as u64, 4) });
        says(0, 8 * PAGE);
        assert_eq!(here(40 * PAGE), 9);
        // SAFETY: inside the mapped memory.
        unsafe { mapper.says(base, 40 * PAGE, PAGE, false) };
        assert_eq!(here(40 * PAGE), 0);
        // A part that went for itself, and is taken back without a word: the next look at the whole sees it.
        put(30 * PAGE, 11);
        says(30 * PAGE, 4);
        assert_eq!(here(30 * PAGE), 11);
        put(30 * PAGE, 0);
        says(0, LEN);
        assert_eq!(here(30 * PAGE), 0);
        // What the card wrote beside a piece stays.
        gpu.run(|list| unsafe { list.CopyBufferRegion(&card, 50 * PAGE as u64 + 4, &card, 5 * PAGE as u64, 4) });
        put(50 * PAGE, 12);
        says(50 * PAGE, 4);
        assert_eq!((here(50 * PAGE), here(50 * PAGE + 4)), (12, 9));
        // Pieces that touch are one copy, with a hole between them they are two.
        let lines = Lines::new((own, PAGE as u64), (card, 0), LEN);
        // SAFETY: inside.
        unsafe { (lines.says(base, 4000, 200, true), lines.says(base, 4205, 4, false), lines.says(base, 4100, 104, false)) };
        assert_eq!(lines.take().iter().map(|c| (c.at, c.off, c.len)).collect::<Vec<_>>(), [(4000, 4000 + 4096, 204), (4205, 4205 + 4096, 4)]);
        assert!(lines.take().is_empty());
    }

    #[test]
    fn the_last_bytes_written_stay_and_the_ring_goes_round() {
        let Some(gpu) = Gpu::get() else { return };
        let mapper = Mapper::with(&gpu.device, true).unwrap();
        let to = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, PIECE, D3D12_RESOURCE_FLAG_NONE);
        // Three times what the ring holds, all to one place, and a small one over the end of each.
        for n in 0..(3 * ROOM / PIECE) as u8 {
            let (large, small) = (vec![n; PIECE as usize], [n ^ 0x55; 100]);
            // SAFETY: both are that long.
            unsafe {
                mapper.carry(&to, 0, large.as_ptr(), PIECE).unwrap();
                mapper.carry(&to, PIECE - 100, small.as_ptr(), 100).unwrap();
            }
        }
        mapper.settle();
        let last = (3 * ROOM / PIECE) as u8 - 1;
        assert_eq!(gpu.read_buffer(&to, PIECE - 101, 3), [last, last ^ 0x55, last ^ 0x55]);
        assert_eq!(gpu.read_buffer(&to, 0, 2), [last, last]);
    }
}

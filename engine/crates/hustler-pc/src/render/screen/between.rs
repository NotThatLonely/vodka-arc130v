//! Pictures between two of the engine's (`LARP_NPU_FG=<the network's file>`, or `none` to do without it).
//!
//! The engine's thread leaves copies of the picture and of the interface ([`Between::take`]). The engine says of a frame where each texel was in the
//! one before; the card makes of it how things move in the middle. Where the engine says nothing (its menus), the last two pictures are small what the
//! PC's NPU has its network ([`npu`]) look at, which says where the middle finds its texels in each ([`think`]). Another thread has the card draw that
//! middle in full size, lays the interface over it, and shows it and then the engine's own, half a frame apart ([`present`]). Those two are drawn and
//! presented on a queue of their own, which goes before the engine's: that one always has a frame of work waiting.
//!
//! The network once had a say in every picture. It helped as long as the card's part was coarse; since that knows what is hidden and what turned back, it
//! found nothing in most and tore faces and walls apart in some (`docs/PC_RENDER.md`).
//!
//! The interface is never guessed at: what lies over the middle is that of the frame behind it.
//!
//! A picture is therefore seen later by half a frame and the time the NPU takes. Without the network (it is compiled for some seconds first), and when
//! the NPU does not keep up, the engine's are shown as they come.
//!
//! The idea is that of sdil87/ally-fg (RIFE on an AMD NPU, for any window); nothing of its program is here. The network is RIFE's, hzwer's
//! Practical-RIFE (MIT), as `scripts/npu-fg/make-model.py` makes it.
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use super::super::pace::sleep;
use super::*;

mod npu;

/// The network's pictures.
const SMALL: [u32; 2] = [384, 240];
const TEXELS: usize = SMALL[0] as usize * SMALL[1] as usize;
/// In the memory of a frame's answer: four halves a texel, and behind them the mask's one. (Both begin where a copy into a texture may.)
const FLOW: [u32; 2] = [0, 8 * SMALL[0]];
const MASK: [u32; 2] = [8 * TEXELS as u32, 2 * SMALL[0]];
/// Frames there are copies of: two that are shown, one the NPU has, the others wait for the card.
const FRAMES: usize = 6;
const MIDDLE: DXGI_FORMAT = DXGI_FORMAT_R10G10B10A2_UNORM;
/// The programs of `shaders/between.hlsl`.
const PROGRAMS: [&[u8]; 6] = [
    include_bytes!("../../../shaders/between_clear.dxil"),
    include_bytes!("../../../shaders/between_mark.dxil"),
    include_bytes!("../../../shaders/between_splat.dxil"),
    include_bytes!("../../../shaders/between_guess.dxil"),
    include_bytes!("../../../shaders/between_small.dxil"),
    include_bytes!("../../../shaders/between_middle.dxil"),
];
const CLEAR: usize = 0;
const MARK: usize = 1;
const SPLAT: usize = 2;
const GUESS: usize = 3;
const MAKE_SMALL: usize = 4;
const MAKE_MIDDLE: usize = 5;
/// Views a list needs at the most: those of the guess, and those of the small pictures.
const VIEWS: u32 = 10;
const OF_SMALL: u32 = 7;

/// The network's file (or `none`), if the player wants this.
fn network() -> Option<&'static PathBuf> {
    static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
    FILE.get_or_init(|| std::env::var_os("LARP_NPU_FG").filter(|v| !v.is_empty()).map(PathBuf::from)).as_ref()
}

pub(crate) fn wanted() -> bool {
    network().is_some()
}

/// Finds the way from two small pictures to their middle: into the first memory the flow, into the second the mask.
pub(super) type Finds = Box<dyn FnMut([*const f32; 2], *mut u16, *mut u16) -> Result<(), String> + Send>;
/// Makes that, on a thread that may take its time.
pub(super) type Opens = Box<dyn FnOnce() -> Result<Finds, String> + Send>;

/// The NPU, if the player wants it.
pub(super) fn on_the_npu() -> Option<Opens> {
    let file = network()?;
    if file.as_os_str() == "none" {
        // SAFETY: as below; nothing is said of any texel.
        return Some(Box::new(|| Ok(Box::new(|_, flow, mask| unsafe {
            flow.write_bytes(0, 4 * TEXELS);
            mask.write_bytes(0, TEXELS);
            Ok(())
        }))));
    }
    Some(Box::new(move || {
        let network = npu::Network::open(file)?;
        // SAFETY: the memory is a frame's, which [`think`] has alone.
        Ok(Box::new(move |pictures, flow, mask| unsafe { network.run(SMALL, pictures, flow, mask) }))
    }))
}

/// A buffer the processor has as well.
struct Shared {
    buffer: ID3D12Resource,
    at: *mut u8,
}

impl Shared {
    /// `read`: the card writes it and the processor reads it; else the other way round.
    fn new(device: &ID3D12Device, bytes: usize, read: bool) -> Result<Shared, String> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: if read { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
            ..Default::default()
        };
        // (A plain heap to read from takes only copies. This is the same memory, and programs write it.)
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: if read { D3D12_CPU_PAGE_PROPERTY_WRITE_BACK } else { D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE },
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let (mut buffer, mut at): (Option<ID3D12Resource>, _) = (None, std::ptr::null_mut());
        // SAFETY: a plain creation; it stays mapped as long as it lives.
        unsafe {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)
                .map_err(err("memory for the NPU"))?;
            let buffer = buffer.ok_or("no memory for the NPU")?;
            buffer.Map(0, None, Some(&mut at)).map_err(err("memory for the NPU"))?;
            Ok(Shared { buffer, at: at.cast() })
        }
    }
}

/// What a frame left: copies of its picture and of the interface over it. They are at home.
struct Slot {
    size: [u32; 2],
    picture: Option<Layer>,
    over: Option<Layer>,
    /// How things move between the frame before and this one, as the engine has it; who comes where, and what of the one before is still to be seen,
    /// which that is made of; and how large they are.
    guess: Option<([ID3D12Resource; 3], [u32; 2])>,
    /// The picture before and this one, both brought to the middle that way.
    small: Shared,
    /// How the middle comes about from there.
    answer: Shared,
    /// Textures for the copies.
    kept: [Option<ID3D12Resource>; 2],
}

/// A copy, and as what it is shown.
struct Layer {
    texture: ID3D12Resource,
    format: DXGI_FORMAT,
    bright: bool,
}

impl Layer {
    fn part(&self) -> Part<'_> {
        Part { texture: &self.texture, format: self.format, bright: self.bright }
    }
}

// SAFETY: D3D12 resources are free-threaded; the memory is written by whoever has the frame at the time.
unsafe impl Send for Slot {}
// SAFETY: as above.
unsafe impl Sync for Slot {}

impl Slot {
    fn kind(&self) -> ([u32; 2], Option<(DXGI_FORMAT, bool)>) {
        (self.size, self.picture.as_ref().map(|p| (p.format, p.bright)))
    }
}

/// A frame the card is at.
struct Job {
    slot: Arc<Slot>,
    /// The one before it, if something can lie between the two.
    before: Option<Arc<Slot>>,
    /// The card is through with it when its fence is here.
    until: u64,
    frame: u64,
}

/// A frame to be shown.
struct Shown {
    slot: Arc<Slot>,
    frame: u64,
    /// The one before it, if the way to the middle is known.
    before: Option<Arc<Slot>>,
    /// When the card was through with it, and what the NPU took.
    arrived: Instant,
    thought: Option<Duration>,
}

/// The engine's side.
pub(super) struct Between {
    feed: Mutex<Feed>,
    jobs: Sender<Job>,
}

struct Feed {
    device: ID3D12Device,
    /// The engine's.
    queue: ID3D12CommandQueue,
    air: Air,
    tools: Tools,
    slots: Vec<Arc<Slot>>,
    /// The last frame, and what the engine left of it.
    last: Option<(Arc<Slot>, Option<xefg::Input>)>,
}

impl Between {
    /// `queue`: the engine's. `state`: what shows the pictures, on a queue of its own.
    pub(super) fn new(device: &ID3D12Device, queue: ID3D12CommandQueue, state: Arc<Mutex<State>>, opens: Opens) -> Result<Between, String> {
        let air = Air::new(device)?;
        let (jobs, given) = mpsc::channel();
        let (thought, shown) = mpsc::channel();
        let (fence, tools) = (air.fence.clone(), Tools::new(device)?);
        let mixer = Mixer::new(device)?;
        thread("pc-npu", move || think(&given, &thought, &fence, opens))?;
        thread("pc-between", move || present(&shown, &state, mixer))?;
        Ok(Between { feed: Mutex::new(Feed { device: device.clone(), queue, air, tools, slots: Vec::new(), last: None }), jobs })
    }

    /// The engine shows a frame: `under` of `size`, and over it `over`, and what it `left` of it. Their textures are kept until the copies are made.
    pub(super) fn take(&self, size: [u32; 2], under: &Part, over: Option<&Part>, keeps: Vec<Keep>, left: Option<xefg::Input>) -> Result<(), String> {
        let Feed { device, queue, air, tools, slots, last } = &mut *lock(&self.feed);
        let frame = frames::so_far() + 1;
        let free = free(slots, device)?;
        let slot = Arc::get_mut(&mut slots[free]).ok_or("a frame's copy is in use")?;
        slot.size = size;
        let n = air.open(device)?;
        let list = air.all[n].list.clone();
        // SAFETY: an open list of ours. The engine's pictures are at home and live until it has run, and so do the copies.
        unsafe {
            let copy = |part: &Part, kept: &mut Option<ID3D12Resource>| -> Result<Layer, String> {
                if !kept.as_ref().is_some_and(|k| xefg::same(k, part.texture)) {
                    *kept = Some(xefg::like(device, part.texture).map_err(err("a frame's copy"))?);
                }
                let texture = kept.clone().ok_or("no memory for a frame's copy")?;
                list.CopyResource(&texture, part.texture);
                Ok(Layer { texture, format: part.format, bright: part.bright })
            };
            let [first, second] = &mut slot.kept;
            slot.picture = Some(copy(under, first)?);
            slot.over = over.map(|over| copy(over, second)).transpose()?;
        }
        // (After another size or format, or a cut to another place, nothing lies between.)
        let cut = left.as_ref().is_some_and(|l| l.reset);
        let before = last.take().filter(|(b, _)| b.kind() == slot.kind() && !cut);
        if let Some((before, left_before)) = &before {
            // SAFETY: as above; the frame before is kept with the list.
            unsafe { tools.look(device, &list, n, before, slot, left.as_ref().zip(left_before.as_ref()))? };
        }
        let before = before.map(|(b, _)| b);
        air.all[n].pictures = keeps.into_iter().chain(before.clone().map(|b| b as Keep)).collect();
        air.fly(n, queue)?;
        let slot = slots[free].clone();
        *last = Some((slot.clone(), left));
        let job = Job { slot, before, until: air.n, frame };
        self.jobs.send(job).map_err(|_| "nobody shows pictures any more".to_string())
    }
}

/// The place of a frame's copy that nobody uses. (The engine waits here when it is faster than what shows its pictures.)
fn free(slots: &mut Vec<Arc<Slot>>, device: &ID3D12Device) -> Result<usize, String> {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(i) = slots.iter_mut().position(|s| Arc::get_mut(s).is_some()) {
            return Ok(i);
        }
        if slots.len() < FRAMES {
            let (small, answer) = (Shared::new(device, 24 * TEXELS, true)?, Shared::new(device, 10 * TEXELS, false)?);
            slots.push(Arc::new(Slot { size: [0; 2], picture: None, over: None, guess: None, small, answer, kept: [None, None] }));
            continue;
        }
        if Instant::now() > until {
            return Err("the last frames are not shown yet".into());
        }
        std::thread::sleep(Duration::from_micros(300));
    }
}

const COPIED: (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS) = (D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_ACCESS_COPY_DEST);
const WRITTEN: (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS) = (D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS);
const READ: (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS) = (D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_SHADER_RESOURCE);

/// What comes next waits for what was done before. (Said exactly: Intel's driver waits for nothing at one for anything by anybody.)
///
/// # Safety
/// An open list.
unsafe fn then(
    list: &ID3D12GraphicsCommandList7,
    done: (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS),
    next: (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS),
) {
    let one = D3D12_GLOBAL_BARRIER { SyncBefore: done.0, SyncAfter: next.0, AccessBefore: done.1, AccessAfter: next.1 };
    let group = [D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &one } }];
    // SAFETY: the caller's.
    unsafe { list.Barrier(&group) };
}

fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> Result<(), String> {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    let run = move || {
        // SAFETY: this thread. (Its work is short, and a picture waits for it. Without that it is only less even.)
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        f();
    };
    std::thread::Builder::new().name(name.into()).spawn(run).map(drop).map_err(|e| format!("a thread: {e}"))
}

/// Until `fence` has come to `n`.
fn wait(fence: &ID3D12Fence, n: u64) {
    // SAFETY: a fence of ours. (Without an event the call itself waits.)
    unsafe {
        if fence.GetCompletedValue() < n {
            let _ = fence.SetEventOnCompletion(n, Default::default());
        }
    }
}

/// The thread that has the NPU: every frame the card is through with goes on, with the way to the middle between it and the last one.
fn think(jobs: &Receiver<Job>, to: &Sender<Shown>, fence: &ID3D12Fence, opens: Opens) {
    let (opened, network) = mpsc::channel();
    let opening = move || {
        let began = Instant::now();
        match opens() {
            Ok(finds) => {
                tracing::info!("NPU frame generation: the network is ready after {:.1} s", began.elapsed().as_secs_f32());
                let _ = opened.send(finds);
            }
            Err(why) => tracing::error!("NPU frame generation is off: {why}"),
        }
    };
    if let Err(why) = std::thread::Builder::new().name("pc-npu-opens".into()).spawn(opening) {
        tracing::error!("NPU frame generation is off: a thread: {why}");
    }
    let mut finds: Option<Finds> = None;
    let mut next: Option<Job> = None;
    while let Some(Job { slot, before, until, frame }) = next.take().or_else(|| jobs.recv().ok()) {
        wait(fence, until);
        let arrived = Instant::now();
        finds = finds.or_else(|| network.try_recv().ok());
        next = jobs.try_recv().ok();
        // SAFETY: a plain query. (The card has made another one already: this one is late.)
        let late = next.as_ref().is_some_and(|job| unsafe { fence.GetCompletedValue() } >= job.until);
        let known = finds.as_mut().zip(before.filter(|_| !late)).and_then(|(find, before)| {
            // SAFETY: inside the frame's memory.
            let (second, mask) = unsafe { (slot.small.at.add(12 * TEXELS), slot.answer.at.add(MASK[0] as usize)) };
            match find([slot.small.at.cast(), second.cast()], slot.answer.at.cast(), mask.cast()) {
                Ok(()) => Some(before),
                Err(why) => {
                    tracing::error!("NPU frame generation stops: {why}");
                    None
                }
            }
        });
        let thought = known.is_some().then(|| arrived.elapsed());
        if to.send(Shown { slot, frame, before: known, arrived, thought }).is_err() {
            return;
        }
    }
}

/// The thread that shows them.
fn present(shown: &Receiver<Shown>, state: &Mutex<State>, mut mixer: Mixer) {
    let (mut clock, mut meter) = (Clock::default(), Meter::new());
    while let Ok(Shown { slot, frame, before, arrived, thought }) = shown.recv() {
        let Some(picture) = &slot.picture else { continue };
        let [middle, own] = clock.next(arrived, Instant::now(), before.is_some());
        let mut show = |under: Part, before: Option<&Arc<Slot>>, mixer: Option<&mut Mixer>, at: Instant| -> Result<bool, String> {
            let keeps = before.into_iter().chain([&slot]).map(|s| s.clone() as Keep).collect();
            let look = Look {
                under,
                over: slot.over.as_ref().map(Layer::part),
                size: slot.size,
                format: picture.format,
                keeps,
                frame,
                between: before.is_some(),
            };
            let first = |device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, n| match (mixer, before) {
                (Some(mixer), Some(before)) => mixer.mix(device, list, n, before, &slot),
                _ => Ok(()),
            };
            let Some(number) = lock(state).draw(look, None, first)? else { return Ok(false) };
            sleep(at.saturating_duration_since(Instant::now()));
            let mut s = lock(state);
            // SAFETY: a plain query.
            let ready = unsafe { s.air.fence.GetCompletedValue() } >= s.air.n;
            s.present(number)?;
            meter.shown(ready);
            Ok(true)
        };
        let both = match &before {
            Some(before) => {
                let made = mixer.middle(slot.size).map(|texture| Layer { texture, format: MIDDLE, bright: picture.bright });
                made.and_then(|made| show(made.part(), Some(before), Some(&mut mixer), middle))
            }
            None => Ok(true),
        };
        let done = both.and_then(|goes_on| if goes_on { show(picture.part(), None, None, own) } else { Ok(false) });
        xefg::shows(1 + u32::from(before.is_some()));
        match done {
            Ok(true) => meter.frame(arrived, thought),
            Ok(false) => return,
            Err(why) => lock(state).failed(why),
        }
    }
}

// ---------------------------------------------------------------------------
// When they are shown
// ---------------------------------------------------------------------------

/// Pictures are shown as evenly as the engine's come on the whole, not as each of them comes.
#[derive(Default)]
struct Clock {
    last: Option<Instant>,
    /// How long a frame takes lately, and when the last one would have come if all took as long.
    every: Duration,
    beat: Option<Instant>,
    /// So long after its beat the middle is shown: what the slowest of the last frames needed, but no more than a frame.
    behind: Duration,
}

/// A frame that comes after a longer time than this begins the beat anew.
const PAUSE: Duration = Duration::from_millis(100);

impl Clock {
    /// When to show the middle, and when the engine's own picture, of a frame that came at `arrived` and is ready `now`. Without a middle there is
    /// nothing to be even with.
    fn next(&mut self, arrived: Instant, now: Instant, between: bool) -> [Instant; 2] {
        let took = self.last.replace(arrived).map(|last| arrived.saturating_duration_since(last)).filter(|&t| t < PAUSE);
        let beat = match took.zip(self.beat) {
            Some((took, beat)) => {
                self.every = if self.every.is_zero() { took } else { (self.every * 15 + took) / 16 };
                let due = beat + self.every;
                due + arrived.saturating_duration_since(due) / 8 - due.saturating_duration_since(arrived) / 8
            }
            None => arrived,
        };
        self.beat = Some(beat);
        if !between {
            return [now; 2];
        }
        let needed = now.saturating_duration_since(beat);
        self.behind = needed.max(self.behind - self.behind.saturating_sub(needed) / 128).min(self.every);
        let middle = (beat + self.behind).max(now);
        [middle, middle + self.every / 2]
    }
}

/// What the log hears of it.
struct Meter {
    since: Instant,
    last: Instant,
    /// Milliseconds: from one picture to the next, what the NPU took, and from the card's end to the engine's picture on the screen.
    apart: Vec<f32>,
    thought: Vec<f32>,
    later: Vec<f32>,
    /// Frames without a middle, and pictures the card was still at when they were to be shown.
    without: u32,
    unready: u32,
}

impl Meter {
    fn new() -> Meter {
        let now = Instant::now();
        Meter { since: now, last: now, apart: Vec::new(), thought: Vec::new(), later: Vec::new(), without: 0, unready: 0 }
    }

    fn shown(&mut self, ready: bool) {
        let now = Instant::now();
        self.apart.push((now - self.last).as_secs_f32() * 1000.0);
        self.last = now;
        self.unready += u32::from(!ready);
    }

    fn frame(&mut self, arrived: Instant, thought: Option<Duration>) {
        self.later.push(arrived.elapsed().as_secs_f32() * 1000.0);
        self.thought.extend(thought.map(|t| t.as_secs_f32() * 1000.0));
        self.without += u32::from(thought.is_none());
        let seconds = self.since.elapsed().as_secs_f32();
        if seconds >= 5.0 {
            let rate = |n: usize| n as f32 / seconds;
            tracing::info!(
                "NPU frame generation: {:.1} frames a second, {:.1} pictures shown, {}; the NPU took {}; shown after {}; {} frames without a middle, {} pictures not ready in time",
                rate(self.later.len()),
                rate(self.apart.len()),
                spread(&mut self.apart),
                spread(&mut self.thought),
                spread(&mut self.later),
                self.without,
                self.unready
            );
            *self = Meter { last: self.last, ..Meter::new() };
        }
    }
}

/// The one in the middle, and how far most of them go.
fn spread(all: &mut [f32]) -> String {
    all.sort_unstable_by(f32::total_cmp);
    let at = |part: f32| all.get((all.len() as f32 * part) as usize).copied().unwrap_or(0.0);
    format!("{:.1} ms ({:.1} to {:.1}, at most {:.1})", at(0.5), at(0.05), at(0.95), all.last().unwrap_or(&0.0))
}

// ---------------------------------------------------------------------------
// The card's part
// ---------------------------------------------------------------------------

/// The programs, and views for a list each.
struct Tools {
    signature: ID3D12RootSignature,
    programs: Vec<ID3D12PipelineState>,
    views: ID3D12DescriptorHeap,
    step: u32,
}

impl Tools {
    fn new(device: &ID3D12Device) -> Result<Tools, String> {
        let parameters = [
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS { Num32BitValues: CONSTANTS as u32, ..Default::default() } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER1_0 { Descriptor: D3D12_ROOT_DESCRIPTOR1::default() },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let signature = signature(device, &parameters, D3D12_SHADER_VISIBILITY_ALL)?;
        let pipeline = |code: &[u8]| {
            let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(signature.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            // SAFETY: a description that lives for the call, with a program of ours; and the reference it took, once.
            unsafe {
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
                ManuallyDrop::drop(&mut desc.pRootSignature);
                made.map_err(err("a program for the middle"))
            }
        };
        let programs = PROGRAMS.iter().map(|code| pipeline(code)).collect::<Result<_, _>>()?;
        let heap = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: VIEWS * IN_THE_AIR as u32,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            ..Default::default()
        };
        // SAFETY: a plain creation and a query.
        unsafe {
            let views = device.CreateDescriptorHeap(&heap).map_err(err("views for the middle"))?;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            Ok(Tools { signature, programs, views, step })
        }
    }

    fn at(&self, n: usize, i: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        // SAFETY: a plain query.
        let first = unsafe { self.views.GetCPUDescriptorHandleForHeapStart() }.ptr;
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first + self.step as usize * (VIEWS as usize * n + i as usize) }
    }

    /// The `i`th view of the list at `n`, to read a texture.
    ///
    /// # Safety
    /// The list is recorded now.
    unsafe fn view(&self, device: &ID3D12Device, n: usize, i: u32, texture: &ID3D12Resource, format: DXGI_FORMAT) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
        };
        // SAFETY: the caller's; a slot of that list's.
        unsafe { device.CreateShaderResourceView(texture, Some(&desc), self.at(n, i)) };
    }

    /// The `i`th view of the list at `n`, to write a texture.
    ///
    /// # Safety
    /// As [`Self::view`].
    unsafe fn written(&self, device: &ID3D12Device, n: usize, i: u32, texture: &ID3D12Resource, format: DXGI_FORMAT) {
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: format, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
        // SAFETY: the caller's; a slot of that list's.
        unsafe { device.CreateUnorderedAccessView(texture, None, Some(&desc), self.at(n, i)) };
    }

    /// Makes the list at `n` ready for programs.
    ///
    /// # Safety
    /// An open list.
    unsafe fn begin(&self, list: &ID3D12GraphicsCommandList7) {
        // SAFETY: the caller's.
        unsafe {
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.signature);
        }
    }

    /// Runs a program over `texels`, with the views of the list at `n` from the `i`th on.
    ///
    /// # Safety
    /// An open list that is ready; what its views name lives until it has run.
    unsafe fn run(&self, list: &ID3D12GraphicsCommandList7, program: usize, [n, i]: [usize; 2], sizes: &Sizes, texels: [u32; 2]) {
        let Sizes { size, moved, scale, known } = *sizes;
        let views = VIEWS * n as u32 + i as u32;
        // (As the constants of the programs lie.)
        let constants: [u32; CONSTANTS] = [views, size[0], size[1], 0, moved[0], moved[1], scale[0].to_bits(), scale[1].to_bits(), known.into()];
        // SAFETY: the caller's.
        unsafe {
            list.SetPipelineState(&self.programs[program]);
            list.SetComputeRoot32BitConstants(0, CONSTANTS as u32, constants.as_ptr().cast(), 0);
            list.Dispatch(texels[0].div_ceil(8), texels[1].div_ceil(8), 1);
        }
    }

    /// Records what the network looks at: the pictures of two frames, brought to their middle as far as the engine knows how. `left`: what it left of
    /// the later one, and of the one before.
    ///
    /// # Safety
    /// An open list; all that is named lives until it has run.
    unsafe fn look(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        n: usize,
        before: &Slot,
        after: &mut Slot,
        left: Option<(&xefg::Input, &xefg::Input)>,
    ) -> Result<(), String> {
        let (a, b) = before.picture.as_ref().zip(after.picture.as_ref()).ok_or("a frame without a picture")?;
        // (The engine draws a frame's first ones, and its menus, with other sizes.)
        let left = left.filter(|(l, before)| l.size == before.size && !l.size.contains(&0));
        let moved = left.map_or([1; 2], |(l, _)| l.size);
        let sizes = Sizes { size: after.size, moved, scale: left.map_or([0.0; 2], |(l, _)| l.motion_scale), known: left.is_some() };
        if after.guess.as_ref().is_none_or(|(_, of)| *of != moved) {
            let one = |format| texture(device, moved, format, true);
            after.guess = Some(([one(GUESS_FORMAT)?, one(DXGI_FORMAT_R32_UINT)?, one(DXGI_FORMAT_R32_UINT)?], moved));
        }
        let ([guess, comes, seen], _) = after.guess.as_ref().ok_or("no texture for the guess")?;
        // SAFETY: the caller's. (Copies before, programs behind them, each waiting for what it reads.)
        unsafe {
            self.begin(list);
            then(list, COPIED, READ);
            self.written(device, n, 4, guess, GUESS_FORMAT);
            barrier(list, guess, Use::Home, Use::Written);
            if let Some((l, l_before)) = left {
                self.view(device, n, 0, &l.motion, DXGI_FORMAT_R16G16_FLOAT);
                self.view(device, n, 1, &l.depth, deep(&l.depth));
                self.view(device, n, 2, &l_before.depth, deep(&l_before.depth));
                self.written(device, n, 3, comes, DXGI_FORMAT_R32_UINT);
                self.view(device, n, 5, &l_before.motion, DXGI_FORMAT_R16G16_FLOAT);
                self.written(device, n, 6, seen, DXGI_FORMAT_R32_UINT);
                barrier(list, comes, Use::Home, Use::Written);
                barrier(list, seen, Use::Home, Use::Written);
                self.run(list, CLEAR, [n, 0], &sizes, moved);
                then(list, WRITTEN, WRITTEN);
                self.run(list, MARK, [n, 0], &sizes, moved);
                then(list, WRITTEN, WRITTEN);
                self.run(list, SPLAT, [n, 0], &sizes, moved);
                then(list, WRITTEN, WRITTEN);
                self.run(list, GUESS, [n, 0], &sizes, moved);
                barrier(list, comes, Use::Written, Use::Home);
                barrier(list, seen, Use::Written, Use::Home);
            } else {
                self.run(list, GUESS, [n, 0], &sizes, moved);
            }
            barrier(list, guess, Use::Written, Use::Home);
            self.view(device, n, OF_SMALL, &a.texture, a.format);
            self.view(device, n, OF_SMALL + 1, &b.texture, b.format);
            self.view(device, n, OF_SMALL + 2, guess, GUESS_FORMAT);
            list.SetComputeRootUnorderedAccessView(1, after.small.buffer.GetGPUVirtualAddress());
            // (Whoever reads what this writes waits for the fence, which everything written is there for.)
            self.run(list, MAKE_SMALL, [n, OF_SMALL as usize], &sizes, SMALL);
        }
        Ok(())
    }
}

/// What the programs are told.
struct Sizes {
    /// The picture's.
    size: [u32; 2],
    /// The motion's, and by how much it counts.
    moved: [u32; 2],
    scale: [f32; 2],
    known: bool,
}

const CONSTANTS: usize = 9;
const GUESS_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

/// As what a program reads the depth of such a texture.
fn deep(texture: &ID3D12Resource) -> DXGI_FORMAT {
    // SAFETY: a question about a live texture.
    match unsafe { texture.GetDesc() }.Format {
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        _ => DXGI_FORMAT_R32_FLOAT,
    }
}

/// Draws the middle.
struct Mixer {
    device: ID3D12Device,
    tools: Tools,
    flow: ID3D12Resource,
    mask: ID3D12Resource,
    middle: Option<([u32; 2], ID3D12Resource)>,
}

/// A texture, at home.
fn texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, written: bool) -> Result<ID3D12Resource, String> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: size[0].into(),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: if written { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made) }
        .map_err(err("a texture for the middle"))?;
    made.ok_or_else(|| "no texture for the middle".into())
}

impl Mixer {
    fn new(device: &ID3D12Device) -> Result<Mixer, String> {
        let flow = texture(device, SMALL, DXGI_FORMAT_R16G16B16A16_FLOAT, false)?;
        let mask = texture(device, SMALL, DXGI_FORMAT_R16_FLOAT, false)?;
        Ok(Mixer { device: device.clone(), tools: Tools::new(device)?, flow, mask, middle: None })
    }

    /// Where the middle is drawn. (One is enough: what draws it comes behind what read the last one, on one queue.)
    fn middle(&mut self, size: [u32; 2]) -> Result<ID3D12Resource, String> {
        match &self.middle {
            Some((of, texture)) if *of == size => Ok(texture.clone()),
            _ => {
                let made = texture(&self.device, size, MIDDLE, true)?;
                self.middle = Some((size, made.clone()));
                Ok(made)
            }
        }
    }

    /// Records it, into the present's list at `n`.
    fn mix(&mut self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, n: usize, before: &Slot, after: &Slot) -> Result<(), String> {
        let into = self.middle(after.size)?;
        let (a, b) = before.picture.as_ref().zip(after.picture.as_ref()).ok_or("a frame without a picture")?;
        let ([guess, ..], moved) = after.guess.as_ref().ok_or("a frame without a guess")?;
        // SAFETY: an open list. Rows inside the answer's memory, which the NPU is through with; textures that live on, or that the list keeps.
        unsafe {
            for (to, [offset, pitch], format) in [(&self.flow, FLOW, DXGI_FORMAT_R16G16B16A16_FLOAT), (&self.mask, MASK, DXGI_FORMAT_R16_FLOAT)] {
                let place = |r: &ID3D12Resource, kind, what| D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(r),
                    Type: kind,
                    Anonymous: what,
                };
                let rows = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: offset.into(),
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: SMALL[0], Height: SMALL[1], Depth: 1, RowPitch: pitch },
                };
                let from =
                    place(&after.answer.buffer, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: rows });
                let to = place(to, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 });
                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
            then(list, COPIED, READ);
            self.tools.view(device, n, 0, &a.texture, a.format);
            self.tools.view(device, n, 1, &b.texture, b.format);
            self.tools.view(device, n, 2, guess, GUESS_FORMAT);
            self.tools.view(device, n, 3, &self.flow, DXGI_FORMAT_R16G16B16A16_FLOAT);
            self.tools.view(device, n, 4, &self.mask, DXGI_FORMAT_R16_FLOAT);
            self.tools.written(device, n, 5, &into, MIDDLE);
            barrier(list, &into, Use::Home, Use::Written);
            self.tools.begin(list);
            let sizes = Sizes { size: after.size, moved: *moved, scale: [0.0; 2], known: true };
            self.tools.run(list, MAKE_MIDDLE, [n, 0], &sizes, after.size);
            barrier(list, &into, Use::Written, Use::Home);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames of 33 ms that come up to 8 ms early or late, and take the NPU 10 to 24.
    #[test]
    fn pictures_are_shown_evenly_and_not_later_than_needed() {
        let began = Instant::now();
        let ms = |n: u64| Duration::from_millis(n);
        let mut clock = Clock::default();
        let mut shown = Vec::new();
        let mut latest = Duration::ZERO;
        for i in 0..600u64 {
            let arrived = began + ms(33 * i + [0, 8, 3, 6, 1][i as usize % 5]);
            // (One frame takes 300 ms: what comes after it is late once, not for good.)
            let ready = arrived + ms([10, 24, 14, 12, 18, 13, 16][i as usize % 7]) + if i == 300 { ms(300) } else { ms(0) };
            let now = shown.last().map_or(ready, |&last: &Instant| ready.max(last));
            let [middle, own] = clock.next(arrived, now, true);
            assert!(middle >= now && own >= middle, "frame {i}");
            shown.extend([middle, own]);
            if i > 500 {
                latest = latest.max(own - arrived);
            }
        }
        let apart: Vec<_> = shown.windows(2).skip(1000).map(|w| (w[1] - w[0]).as_micros()).collect();
        assert!(apart.iter().all(|&us| (13_000..21_000).contains(&us)), "{:?} to {:?}", apart.iter().min(), apart.iter().max());
        // Half a frame, the NPU's longest, what a frame came too early, and a little.
        assert!(latest < ms(17 + 24 + 8 + 6), "{latest:?}");
    }

    /// A white thing goes 32 to the right before a wall that stands, and went twice as fast until then (nothing of it may go on that way). What the
    /// network says besides is not heard.
    #[test]
    fn the_engines_motion_brings_things_to_the_middle() {
        use super::super::tests::fill;
        let Some(gpu) = super::super::super::testgpu::Gpu::get() else { return };
        const SIZE: [u32; 2] = [384, 240];
        const MOVED: [u32; 2] = [192, 120];
        let filled = |size, format: DXGI_FORMAT, texel: &dyn Fn(u32, u32) -> u32| {
            let made = texture(&gpu.device, size, format, false).unwrap();
            fill(&gpu, &made, size, format.0 as u32, texel);
            made
        };
        // Its left edge in the first picture and in the second, in the picture's texels.
        let thing = |left: u32, x: u32, y: u32| (left..left + 60).contains(&x) && (60..160).contains(&y);
        let wall = |x: u32, y: u32| 0xff00_0000 | 40 + x / 4 | (20 + y / 4) << 8;
        let slot = |left| Slot {
            size: SIZE,
            picture: Some(Layer {
                texture: filled(SIZE, DXGI_FORMAT_R8G8B8A8_UNORM, &|x, y| if thing(left, x, y) { !0 } else { wall(x, y) }),
                format: DXGI_FORMAT_R8G8B8A8_UNORM,
                bright: false,
            }),
            over: None,
            guess: None,
            small: Shared::new(&gpu.device, 24 * TEXELS, true).unwrap(),
            answer: Shared::new(&gpu.device, 10 * TEXELS, false).unwrap(),
            kept: [None, None],
        };
        // (`by`: a half, in texels of the motion.)
        let left = |left, by| xefg::Input {
            depth: filled(MOVED, DXGI_FORMAT_R32_FLOAT, &|x, y| if thing(left, 2 * x, 2 * y) { 0.5f32 } else { 0.01 }.to_bits()),
            motion: filled(MOVED, DXGI_FORMAT_R16G16_FLOAT, &|x, y| if thing(left, 2 * x, 2 * y) { by } else { 0 }),
            size: MOVED,
            motion_scale: [1.0; 2],
            jitter: [0.0; 2],
            reset: false,
            planes: [0.0; 2],
            fov: 0.0,
            camera: None,
            consumed: Default::default(),
        };
        let (before, mut after) = (slot(100), slot(132));
        let (left_before, left_after) = (left(100, 0xd000), left(132, 0xcc00));
        let tools = Tools::new(&gpu.device).unwrap();
        let mut mixer = Mixer::new(&gpu.device).unwrap();
        // SAFETY: open lists that are waited for, and memory of the frame's.
        let mut made = |known: bool| unsafe {
            gpu.run(|list| tools.look(&gpu.device, list, 0, &before, &mut after, known.then_some((&left_after, &left_before))).unwrap());
            after.answer.at.write_bytes(if known { 0x44 } else { 0 }, 10 * TEXELS);
            let mut read = None;
            gpu.run(|list| {
                mixer.mix(&gpu.device, list, 0, &before, &after).unwrap();
                read = Some(read_back(&gpu.device, list, &mixer.middle(SIZE).unwrap()).unwrap());
            });
            let (bytes, rows) = read.unwrap();
            let bytes = mapped(&bytes).unwrap();
            // (What the network was to look at in the thing's middle: red of the first and of the second.)
            let seen = [0, 3 * TEXELS].map(|plane| after.small.at.cast::<f32>().add(plane + 110 * 384 + 120).read());
            let at = move |x: usize, y: usize| {
                let texel = u32::from_le_bytes(bytes[y * rows.RowPitch as usize + 4 * x..][..4].try_into().unwrap());
                [texel, texel >> 10].map(|c| ((c & 1023) as f32 / 1023.0 * 255.0).round() as u32)
            };
            (at, seen)
        };
        let (at, seen) = made(true);
        assert!(seen.iter().all(|v| *v > 0.99), "{seen:?}");
        // The thing is half way (116 to 176), and nothing of it where it was or will be.
        for x in (120..172).step_by(4) {
            assert_eq!(at(x, 110), [255; 2], "{x}");
        }
        for x in (90..112).chain(180..200) {
            let want = [40 + x as u32 / 4, 20 + 110 / 4];
            assert!((0..2).all(|c| at(x, 110)[c].abs_diff(want[c]) <= 1), "{x}: {:?} for {want:?}", at(x, 110));
        }
        // Without the engine's word it is where the later picture has it, and only there.
        let (at, _) = made(false);
        assert!(at(104, 110)[0] < 80 && at(188, 110) == [255; 2], "{:?} {:?}", at(104, 110), at(188, 110));
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:#?}");
    }

    #[test]
    fn without_a_middle_nothing_waits() {
        let now = Instant::now();
        assert_eq!(Clock::default().next(now, now, false), [now; 2]);
    }
}

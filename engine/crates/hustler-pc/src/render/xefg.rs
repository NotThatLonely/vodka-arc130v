//! Intel's XeSS frame generation: pictures between those the engine draws (`frame_generation = 2x` to `4x` in the settings, or `LARP_XESS_FG=2` to
//! `6`; it needs [`super::xess`]).
//!
//! It is a swap chain: Intel's stands in the place of ours ([`chain`]), makes the pictures between two presents and paces them itself. With each
//! present it wants the depth and the motion of that frame, the picture without the interface, and the camera ([`Generator::tag`]). Depth and motion
//! are copied where the engine has its picture made larger ([`keep`]), for by the present it draws the next frame with those textures already. What was
//! kept waits for the frame's end ([`frame`]) and its present ([`next`]), which come in the same order. A frame without (menus) is shown as it is.
//!
//! Intel's libraries (`libxess_fg.dll`, `libxell.dll`) are not part of this program ([`super::xess::library`]).
//!
//! Ported from vodka (GPL-3.0-or-later), `crates/larp-gpu/src/xefg.rs`, which has it from MrEikka/jaxe (GPL-3.0). 5x and 6x: [`limit`].
use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{GUID, Interface};

use super::textures::Tex;
use super::xess::{Asked, export, library, load};
use crate::title::get;

mod limit;

type Handle = *mut c_void;

const SUCCESS: i32 = 0;
// xefg_swapchain.h, xefg_swapchain_d3d12.h, xell.h (XeSS SDK 3.0).
const INIT_INVERTED_DEPTH: u32 = 1 << 0;
const HUDLESS_COLOR: u32 = 0;
const DEPTH: u32 = 1;
const MOTION: u32 = 2;
const UNTIL_NEXT_PRESENT: u32 = 0;
const ONLY_NOW: u32 = 1;
const UI_MODE_BACKBUFFER_HUDLESS: u32 = 4;
const LOG_WARNING: u32 = 2;
/// Markers of a frame: its simulation's begin and end, the same of its submission and of its present.
const SIMULATION: [u32; 2] = [0, 1];
const SUBMISSION: [u32; 2] = [2, 3];
const PRESENT: [u32; 2] = [4, 5];
/// The most to one of the engine's that can be asked for, and Intel's own limit on an Arc card.
const HIGHEST: u32 = 6;
const INTEL_HIGHEST: u32 = 4;

#[repr(C)]
struct InitParams {
    application_swap_chain: *mut c_void,
    init_flags: u32,
    max_interpolated_frames: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
    ui_mode: u32,
}

#[repr(C)]
struct ResourceData {
    kind: u32,
    validity: u32,
    base: [u32; 2],
    size: [u32; 2],
    resource: *mut c_void,
    incoming_state: i32,
}

#[repr(C)]
struct FrameConstants {
    view: [f32; 16],
    projection: [f32; 16],
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    reset_history: u32,
    frame_render_time: f32,
}

#[repr(C)]
#[derive(Default)]
struct PresentStatus {
    frames_presented: u32,
    result: i32,
    enabled: u32,
}

#[repr(C)]
#[derive(Default)]
struct Properties {
    required_descriptor_count: u32,
    temp_buffer_heap_size: u64,
    temp_texture_heap_size: u64,
    constant_buffer_size: u64,
    max_supported_interpolations: u32,
}

#[repr(C)]
struct SleepParams {
    minimum_interval_us: u32,
    bits: u32,
}

const _: () = {
    assert!(size_of::<InitParams>() == 72);
    assert!(size_of::<ResourceData>() == 40);
    assert!(size_of::<FrameConstants>() == 152);
    assert!(size_of::<Properties>() == 40);
};

struct Api {
    create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    destroy: unsafe extern "C" fn(Handle) -> i32,
    set_logging: unsafe extern "C" fn(Handle, u32, unsafe extern "C" fn(*const c_char, u32, *mut c_void), *mut c_void) -> i32,
    set_latency: unsafe extern "C" fn(Handle, Handle) -> i32,
    init: unsafe extern "C" fn(Handle, HWND, *const DXGI_SWAP_CHAIN_DESC1, *const c_void, *mut c_void, *mut c_void, *const InitParams) -> i32,
    swap_chain: unsafe extern "C" fn(Handle, *const GUID, *mut *mut c_void) -> i32,
    properties: unsafe extern "C" fn(Handle, *mut Properties) -> i32,
    set_interpolated: unsafe extern "C" fn(Handle, u32) -> i32,
    set_enabled: unsafe extern "C" fn(Handle, u32) -> i32,
    tag_resource: unsafe extern "C" fn(Handle, *mut c_void, u32, *const ResourceData) -> i32,
    tag_constants: unsafe extern "C" fn(Handle, u32, *const FrameConstants) -> i32,
    set_present_id: unsafe extern "C" fn(Handle, u32) -> i32,
    last_status: unsafe extern "C" fn(Handle, *mut PresentStatus) -> i32,
    xell_create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    xell_sleep_mode: unsafe extern "C" fn(Handle, *const SleepParams) -> i32,
    xell_sleep: unsafe extern "C" fn(Handle, u32) -> i32,
    xell_marker: unsafe extern "C" fn(Handle, u32, u32) -> i32,
    xell_destroy: unsafe extern "C" fn(Handle) -> i32,
}

impl Api {
    fn load() -> Result<Api, String> {
        // (The latency library first: the other one asks for it.)
        let xell = load(&library("libxell.dll")?)?;
        let fg = load(&library("libxess_fg.dll")?)?;
        macro_rules! f {
            ($module:expr, $name:literal) => {
                // SAFETY: the library's function, as its header has it.
                unsafe { std::mem::transmute::<usize, _>(export($module, $name)?) }
            };
        }
        Ok(Api {
            create: f!(fg, c"xefgSwapChainD3D12CreateContext"),
            destroy: f!(fg, c"xefgSwapChainDestroy"),
            set_logging: f!(fg, c"xefgSwapChainSetLoggingCallback"),
            set_latency: f!(fg, c"xefgSwapChainSetLatencyReduction"),
            init: f!(fg, c"xefgSwapChainD3D12InitFromSwapChainDesc"),
            swap_chain: f!(fg, c"xefgSwapChainD3D12GetSwapChainPtr"),
            properties: f!(fg, c"xefgSwapChainGetProperties"),
            set_interpolated: f!(fg, c"xefgSwapChainSetNumInterpolatedFrames"),
            set_enabled: f!(fg, c"xefgSwapChainSetEnabled"),
            tag_resource: f!(fg, c"xefgSwapChainD3D12TagFrameResource"),
            tag_constants: f!(fg, c"xefgSwapChainTagFrameConstants"),
            set_present_id: f!(fg, c"xefgSwapChainSetPresentId"),
            last_status: f!(fg, c"xefgSwapChainGetLastPresentStatus"),
            xell_create: f!(xell, c"xellD3D12CreateContext"),
            xell_sleep_mode: f!(xell, c"xellSetSleepMode"),
            xell_sleep: f!(xell, c"xellSleep"),
            xell_marker: f!(xell, c"xellAddMarkerData"),
            xell_destroy: f!(xell, c"xellDestroyContext"),
        })
    }
}

/// How many pictures are to be shown to one of the engine's now, if the player wants more than that one.
pub(super) fn asked() -> Option<u32> {
    static GIVEN: OnceLock<Option<u32>> = OnceLock::new();
    let given = *GIVEN.get_or_init(|| std::env::var("LARP_XESS_FG").ok().and_then(|v| v.trim().trim_end_matches(['x', 'X']).parse().ok()));
    let each = given.or_else(|| crate::settings::pictures_each(crate::settings::XESS)).filter(|n| (2..=HIGHEST).contains(n))?;
    if !super::xess::answers() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!("XeSS frame generation needs XeSS as the upscaler, and stays off"));
        return None;
    }
    Some(each)
}

/// Whether it can be switched on and off while the game runs. (Not where the window's buffers are Streamline's.)
pub(crate) fn switches() -> bool {
    super::xess::answers() && !super::streamline::proxied()
}

/// Somebody makes pictures between the engine's: this module, or DLSS ([`super::framegen`]). Or goes over them ([`super::neural`],
/// [`super::warp`]).
fn wanted() -> bool {
    asked().is_some() || super::framegen::on() || super::neural::on() || super::warp::wanted()
}

/// Whether what the frames leave is counted: also while nobody wants it, where somebody may from one frame to the next (this module, DLSS 5).
fn counted() -> bool {
    wanted() || super::xess::answers()
}

// ---- What a frame leaves for its present --------------------------------------------------------------------------------------------------

/// A frame's depth and motion, as they were when its picture was made larger, and what the engine said of them.
pub(super) struct Input {
    pub(super) depth: ID3D12Resource,
    pub(super) motion: ID3D12Resource,
    pub(super) size: [u32; 2],
    pub(super) motion_scale: [f32; 2],
    pub(super) jitter: [f32; 2],
    pub(super) reset: bool,
    pub(super) planes: [f32; 2],
    pub(super) fov: f32,
    pub(super) camera: Option<Camera>,
    /// What the engine had taken of the mouse and the stick when its camera was read, for [`super::warp`].
    pub(super) consumed: super::warp::ConsumedInput,
}

/// The copies, one pair after the other. The card comes to a frame's copy, its present and the next frame's copy in that order, on one queue; so there
/// need only be more pairs than frames that are recorded and not presented.
const PAIRS: usize = 6;

#[derive(Default)]
struct Frames {
    pairs: [Option<[ID3D12Resource; 2]>; PAIRS],
    turn: usize,
    /// shortcut: copies of another size stay until the end, a few megabytes each time the player changes it. The card may still read them.
    old: Vec<ID3D12Resource>,
    /// Of the frame that is recorded now.
    now: Option<Input>,
    /// Of those that are over and not presented yet, the oldest first.
    over: VecDeque<Option<Input>>,
}

static FRAMES: Mutex<Option<Frames>> = Mutex::new(None);

fn frames() -> MutexGuard<'static, Option<Frames>> {
    FRAMES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A texture for copies of this one, at home.
fn like(device: &ID3D12Device, of: &ID3D12Resource) -> Result<ID3D12Resource, windows::core::Error> {
    // SAFETY: a question about a live texture, and a plain creation.
    unsafe {
        let mut desc = of.GetDesc();
        desc.Flags &= D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        desc.Alignment = 0;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)?;
        made.ok_or_else(windows::core::Error::empty)
    }
}

/// Copies the depth and the motion the upscaler was given, in its list, where both are at home.
pub(super) fn keep(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, asked_for: &Asked, depth: &Tex, motion: &Tex) {
    if !wanted() {
        return;
    }
    let mut frames = frames();
    let f = frames.get_or_insert_default();
    f.turn = (f.turn + 1) % PAIRS;
    let of = [&depth.resource, &motion.resource];
    // SAFETY: questions about live textures.
    let same = |a: &ID3D12Resource, b: &ID3D12Resource| unsafe {
        let (a, b) = (a.GetDesc(), b.GetDesc());
        (a.Width, a.Height, a.Format, a.MipLevels, a.DepthOrArraySize) == (b.Width, b.Height, b.Format, b.MipLevels, b.DepthOrArraySize)
    };
    let fits = f.pairs[f.turn].as_ref().is_some_and(|p| same(&p[0], of[0]) && same(&p[1], of[1]));
    if !fits {
        f.old.extend(f.pairs[f.turn].take().into_iter().flatten());
        f.pairs[f.turn] = match (like(device, of[0]), like(device, of[1])) {
            (Ok(depth), Ok(motion)) => Some([depth, motion]),
            (Err(why), _) | (_, Err(why)) => {
                tracing::warn!(%why, "frame generation: no memory for a frame's depth and motion");
                None
            }
        };
    }
    let Some([depth, motion]) = f.pairs[f.turn].clone() else { return };
    // SAFETY: an open list; textures of one kind each, all in the layout they are at home in, which copies may use. They live on.
    unsafe {
        list.CopyResource(&depth, of[0]);
        list.CopyResource(&motion, of[1]);
        // (What wants to read them waits for the copies.)
        let all = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COPY,
            SyncAfter: D3D12_BARRIER_SYNC_ALL,
            AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
            AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
        };
        list.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &all } }]);
    }
    let camera = camera();
    let consumed = super::warp::seen(camera.as_ref().filter(|_| !asked_for.reset).and_then(|c| super::framegen::View::of(c, asked_for.planes, asked_for.fov)));
    f.now = Some(Input {
        depth,
        motion,
        size: asked_for.render,
        motion_scale: asked_for.motion_scale,
        jitter: asked_for.jitter,
        reset: asked_for.reset,
        planes: asked_for.planes,
        fov: asked_for.fov,
        camera,
        consumed,
    });
}

/// The engine is at the end of a frame.
pub(super) fn frame() {
    if counted() {
        let mut frames = frames();
        let f = frames.get_or_insert_default();
        let now = f.now.take();
        f.over.push_back(now);
    }
}

/// What the frame has left that is presented now.
pub(super) fn next() -> Option<Input> {
    if !counted() {
        return None;
    }
    let mut frames = frames();
    let over = &mut frames.as_mut()?.over;
    // (Frames that were never presented: the one shown now is one of the last.)
    while over.len() > PAIRS - 1 {
        over.pop_front();
    }
    over.pop_front()?
}

// ---- The camera ---------------------------------------------------------------------------------------------------------------------------

/// The engine's camera: its axes right, up and back and its place, each a row; and how it sees.
pub(super) struct Camera {
    pub(super) matrix: [[f32; 4]; 4],
    pub(super) near: f32,
    pub(super) far: f32,
    pub(super) fov_degrees: f32,
    pub(super) aspect: f32,
}

/// Where the engine's program lies.
static BASE: AtomicUsize = AtomicUsize::new(0);

pub(super) fn engine_at(base: usize) {
    BASE.store(base, Relaxed);
}

/// The camera of the frame this thread records.
pub(super) fn camera() -> Option<Camera> {
    let (base, block) = (BASE.load(Relaxed), crate::engine::thread_block());
    let v = crate::engine::places().ok()?.viewports?;
    if base == 0 || block == 0 {
        return None;
    }
    // SAFETY: the thread's data of the engine's, and its records in its image; the number of the record is looked at first.
    unsafe {
        let draws = get::<u32>(block + v.thread_flags) & v.thread_mask != 0;
        let index = get::<i32>(base + v.index[usize::from(draws)]);
        let record = base + v.table + usize::try_from(index).ok().filter(|&i| i < 16)? * v.record;
        let [near, far, fov_degrees, aspect] = get::<[f32; 4]>(record + v.perspective);
        Some(Camera { matrix: get(record + v.camera), near, far, fov_degrees, aspect })
    }
}

impl Camera {
    /// The world to the camera and that to the picture (vectors are rows), if it is a camera at all. Its depth is 1 near and 0 far.
    fn matrices(&self) -> Option<[[f32; 16]; 2]> {
        let row = |i: usize| [0, 1, 2].map(|j| f64::from(self.matrix[i][j]));
        let (axes, at) = ([row(0), row(1), row(2)], row(3));
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let right = (0..3).all(|i| (0..3).all(|j| (dot(axes[i], axes[j]) - f64::from(u8::from(i == j))).abs() < 0.02));
        let (near, far) = (f64::from(self.near.min(self.far)), f64::from(self.near.max(self.far)));
        let (fov, aspect) = (f64::from(self.fov_degrees).to_radians(), f64::from(self.aspect));
        let sees = near > 0.0 && far > near && far.is_finite() && fov > 0.01 && fov < 3.1 && aspect > 0.1 && aspect < 10.0;
        if !right || !sees || !at.iter().all(|v| v.is_finite()) {
            return None;
        }
        let [r, u, b] = axes;
        let view = [r[0], u[0], b[0], 0.0, r[1], u[1], b[1], 0.0, r[2], u[2], b[2], 0.0, -dot(at, r), -dot(at, u), -dot(at, b), 1.0];
        let tall = 1.0 / (fov / 2.0).tan();
        let deep = near / (far - near);
        let projection = [tall / aspect, 0.0, 0.0, 0.0, 0.0, tall, 0.0, 0.0, 0.0, 0.0, deep, -1.0, 0.0, 0.0, far * deep, 0.0];
        Some([view, projection].map(|m| m.map(|v| v as f32)))
    }
}

// ---- The swap chain -----------------------------------------------------------------------------------------------------------------------

/// How many pictures the last present showed (0: only the engine's own).
static EACH: AtomicU32 = AtomicU32::new(0);

/// How many pictures are shown to one of the engine's now.
pub(crate) fn each() -> u32 {
    EACH.load(Relaxed).max(super::streamline::shown_each()).max(1)
}

/// What presents with Intel's swap chain, until [`Generator::retire`].
pub(super) struct Generator {
    api: Api,
    fg: Handle,
    xell: Handle,
    /// The number the present goes by.
    id: u32,
    enabled: bool,
    /// Keeps the last 2 tagged `[depth, motion]` copies alive across `Present` (`UNTIL_NEXT_PRESENT`).
    kept_inputs: VecDeque<[ID3D12Resource; 2]>,
    /// The most pictures between two that the card offers.
    most: u32,
    /// How many to one of the engine's were asked for last.
    each: u32,
    /// The limit was to be raised for it ([`limit`]).
    raised: bool,
    meter: Meter,
}

impl Drop for Generator {
    fn drop(&mut self) {
        self.kept_inputs.clear();
    }
}

// SAFETY: used under the screen's lock, by one thread at a time.
unsafe impl Send for Generator {}

struct Meter {
    since: Instant,
    last: Instant,
    presents: u32,
    shown: u32,
    without: u32,
    longest: f32,
}

impl Meter {
    fn new(last: Instant) -> Meter {
        Meter { since: last, last, presents: 0, shown: 0, without: 0, longest: 0.0 }
    }

    fn presented(&mut self, shown: u32) {
        let now = Instant::now();
        self.longest = self.longest.max((now - self.last).as_secs_f32() * 1000.0);
        self.last = now;
        self.presents += 1;
        self.shown += shown.max(1);
        let seconds = (now - self.since).as_secs_f32();
        if seconds >= 5.0 {
            let (a, b) = (self.presents as f32 / seconds, self.shown as f32 / seconds);
            tracing::info!(
                "XeSS frame generation: {a:.1} presents a second, {b:.1} pictures shown; the longest between two presents {:.1} ms; {} of {} without its inputs",
                self.longest,
                self.without,
                self.presents
            );
            *self = Meter::new(now);
        }
    }
}

unsafe extern "C" fn log(message: *const c_char, _: u32, _: *mut c_void) {
    if !message.is_null() {
        // SAFETY: a text that ends.
        let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        tracing::warn!("XeSS frame generation: {text}");
    }
}

fn went(what: &str, code: i32) -> Result<(), String> {
    if code == SUCCESS { Ok(()) } else { Err(format!("{what}: {code}")) }
}

/// Tells the game's watchdog that all is well. When it hears nothing for half a minute the game ends itself.
pub(super) fn all_is_well() {
    let build = blake3::Hash::from_hex(crate::title::BUILD).ok();
    if let Some(at) = super::hooks::base().zip(build).and_then(|(base, build)| larp_loader::watchdog_heartbeat(base, &build)) {
        // SAFETY: eight aligned bytes of the mapped game that is this build; it only looks whether they changed.
        unsafe { (*(at as *const AtomicU64)).fetch_add(1, Relaxed) };
    }
}

/// Intel's library begins, and nothing is shown until it has.
static BEGINS: AtomicBool = AtomicBool::new(false);

pub(super) fn begins() -> bool {
    BEGINS.load(Relaxed)
}

/// Runs `f` and says meanwhile that [`all_is_well`]. The first time on a driver the library compiles for longer than the game waits (35 s measured on an
/// Arc).
fn fed<T>(f: impl FnOnce() -> T) -> T {
    std::thread::scope(|threads| {
        let (_working, ended) = mpsc::channel::<()>();
        threads.spawn(move || {
            while ended.recv_timeout(Duration::from_secs(1)) == Err(mpsc::RecvTimeoutError::Timeout) {
                all_is_well();
            }
        });
        f()
    })
}

/// Intel's swap chain for a window, which shows `each` pictures to one of the engine's. Without it the window has a plain one, and the log says why.
pub(super) fn chain(
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    window: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
    each: u32,
) -> Option<(IDXGISwapChain3, Generator)> {
    BEGINS.store(true, Relaxed);
    let made = fed(|| make(factory, device, queue, window, desc, each));
    BEGINS.store(false, Relaxed);
    made.inspect_err(|why| tracing::error!("XeSS frame generation is off: {why}")).ok()
}

fn make(
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    window: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
    each: u32,
) -> Result<(IDXGISwapChain3, Generator), String> {
    let api = Api::load()?;
    let (mut xell, mut fg): (Handle, Handle) = (null_mut(), null_mut());
    // SAFETY: a live device, and places for the contexts.
    let made = (|| unsafe {
        went("its latency library", (api.xell_create)(device.as_raw(), &mut xell))?;
        went("its latency library's mode", (api.xell_sleep_mode)(xell, &SleepParams { minimum_interval_us: 0, bits: 1 }))?;
        went("a context", (api.create)(device.as_raw(), &mut fg))?;
        if each > INTEL_HIGHEST {
            // The first context loads the driver's copy of the library. The limit says how large a context is, so the one in use is made after it.
            match limit::raise(HIGHEST - 1) {
                Ok(()) => {
                    (api.destroy)(std::mem::replace(&mut fg, null_mut()));
                    went("a context", (api.create)(device.as_raw(), &mut fg))?;
                }
                Err(why) => tracing::warn!(why, "XeSS frame generation: 5x and 6x are not to be had, 4x at the most"),
            }
        }
        let _ = (api.set_logging)(fg, LOG_WARNING, log, null_mut());
        went("its latency", (api.set_latency)(fg, xell))?;
        let params = InitParams {
            application_swap_chain: null_mut(),
            init_flags: INIT_INVERTED_DEPTH,
            // (As many as the card offers.)
            max_interpolated_frames: u32::MAX,
            creation_node_mask: 0,
            visible_node_mask: 0,
            temp_buffer_heap: null_mut(),
            buffer_heap_offset: 0,
            temp_texture_heap: null_mut(),
            texture_heap_offset: 0,
            pipeline_library: null_mut(),
            ui_mode: UI_MODE_BACKBUFFER_HUDLESS,
        };
        went("its swap chain", (api.init)(fg, window, desc, null(), queue.as_raw(), factory.as_raw(), &params))?;
        let mut chain = null_mut();
        went("its swap chain", (api.swap_chain)(fg, &IDXGISwapChain4::IID, &mut chain))?;
        if chain.is_null() {
            return Err("there is no swap chain".into());
        }
        let chain = IDXGISwapChain4::from_raw(chain).cast::<IDXGISwapChain3>().map_err(|e| e.to_string())?;
        let mut can = Properties::default();
        went("what it can do", (api.properties)(fg, &mut can))?;
        let between = (each - 1).min(can.max_supported_interpolations);
        went("how many between two", (api.set_interpolated)(fg, between))?;
        tracing::info!("XeSS frame generation: {}x of {each}x wanted; the card offers {}x", between + 1, can.max_supported_interpolations + 1);
        Ok((chain, can.max_supported_interpolations))
    })();
    // SAFETY: contexts that live. On an error they go for good, so that the window is free for a plain swap chain.
    unsafe {
        match made {
            Ok((chain, most)) => {
                let it = Generator { api, fg, xell, id: 1, enabled: false, kept_inputs: VecDeque::with_capacity(3), most, each, raised: each > INTEL_HIGHEST, meter: Meter::new(Instant::now()) };
                (it.api.xell_sleep)(xell, it.id);
                Ok((chain, it))
            }
            Err(why) => {
                [(fg, api.destroy), (xell, api.xell_destroy)].into_iter().filter(|(it, _)| !it.is_null()).for_each(|(it, destroy)| _ = destroy(it));
                Err(why)
            }
        }
    }
}

impl Generator {
    /// Whether it can show so many without being made anew.
    pub(super) fn reaches(&self, each: u32) -> bool {
        self.raised || each <= INTEL_HIGHEST
    }

    /// From the next present on it shows `each` to one of the engine's, or as many as there can be.
    pub(super) fn shows(&mut self, each: u32) {
        if std::mem::replace(&mut self.each, each) != each {
            let between = (each - 1).min(self.most);
            self.enable(false);
            // SAFETY: a context that lives, and a count within what it offers.
            let code = unsafe { (self.api.set_interpolated)(self.fg, between) };
            tracing::info!(code, "XeSS frame generation: {}x of {each}x wanted now", between + 1);
        }
    }

    /// It goes, and its pacing with it. The card is through with every present, and nobody has the swap chain or a buffer of it any more.
    pub(super) fn retire(self) {
        // SAFETY: contexts that live, for the last time; the one that asks for the other goes first.
        let codes = unsafe { [(self.api.destroy)(self.fg), (self.api.xell_destroy)(self.xell)] };
        EACH.store(0, Relaxed);
        tracing::info!(?codes, "XeSS frame generation: its swap chain is gone");
    }

    fn enable(&mut self, on: bool) {
        if std::mem::replace(&mut self.enabled, on) != on {
            // SAFETY: a context that lives.
            unsafe { (self.api.set_enabled)(self.fg, u32::from(on)) };
        }
    }

    fn mark(&self, kinds: &[u32]) {
        // SAFETY: a context that lives.
        kinds.iter().for_each(|&kind| unsafe { _ = (self.api.xell_marker)(self.xell, self.id, kind) });
    }

    /// Before anything else is recorded into the present's list: `picture`, of `size` and at home, is the frame without its interface.
    pub(super) fn tag(&mut self, list: &ID3D12GraphicsCommandList7, input: Option<Input>, picture: &ID3D12Resource, size: [u32; 2]) {
        self.mark(&[SIMULATION[0], SIMULATION[1], SUBMISSION[0]]);
        let Some(input) = input else {
            self.meter.without += 1;
            return self.enable(false);
        };
        let of = |kind, resource: &ID3D12Resource, size, validity| ResourceData {
            kind,
            validity,
            base: [0; 2],
            size,
            resource: resource.as_raw(),
            incoming_state: D3D12_RESOURCE_STATE_COMMON.0,
        };
        const NOWHERE: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let [view, projection] = input.camera.as_ref().and_then(Camera::matrices).unwrap_or([NOWHERE; 2]);
        let constants = FrameConstants {
            view,
            projection,
            jitter: input.jitter,
            motion_scale: input.motion_scale,
            reset_history: u32::from(input.reset || !self.enabled),
            frame_render_time: 0.0,
        };
        let all = [
            of(DEPTH, &input.depth, input.size, UNTIL_NEXT_PRESENT),
            of(MOTION, &input.motion, input.size, UNTIL_NEXT_PRESENT),
            of(HUDLESS_COLOR, picture, size, ONLY_NOW),
        ];
        // SAFETY: a context that lives and an open list; the copies live on, and the present keeps the picture until the list has run.
        let tagged = unsafe {
            all.iter()
                .try_for_each(|one| went("a frame's texture", (self.api.tag_resource)(self.fg, list.as_raw(), self.id, one)))
                .and_then(|()| went("a frame's camera", (self.api.tag_constants)(self.fg, self.id, &constants)))
        };
        if tagged.is_ok() {
            self.kept_inputs.push_back([input.depth, input.motion]);
            while self.kept_inputs.len() > 2 {
                self.kept_inputs.pop_front();
            }
        } else if let Err(why) = &tagged {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!("XeSS frame generation: {why}; such a frame is shown as it is (said once)"));
        }
        self.enable(tagged.is_ok());
    }

    /// Presents by `present`, and counts what was shown.
    pub(super) fn present<T>(&mut self, present: impl FnOnce() -> T) -> T {
        self.mark(&[SUBMISSION[1]]);
        // SAFETY: contexts that live.
        unsafe { (self.api.set_present_id)(self.fg, self.id) };
        self.mark(&[PRESENT[0]]);
        let done = present();
        self.mark(&[PRESENT[1]]);
        let mut status = PresentStatus::default();
        // SAFETY: as above, and a place for the answer.
        let known = unsafe { (self.api.last_status)(self.fg, &mut status) } == SUCCESS;
        let shown = if known && self.enabled && status.result >= 0 { status.frames_presented } else { 1 };
        EACH.store(shown, Relaxed);
        self.meter.presented(shown);
        if known && self.enabled && status.result < 0 {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!("XeSS frame generation: nothing between two frames: {} (said once)", status.result));
            self.enable(false);
        }
        self.id += 1;
        // SAFETY: a context that lives. (The next frame begins here: this is where the library waits for its time.)
        unsafe { (self.api.xell_sleep)(self.xell, self.id) };
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_sees_what_is_in_front_of_it() {
        // At (10, 20, 30), its back to +y: it looks down to -y.
        let matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, -1.0, 0.0], [0.0, 1.0, 0.0, 0.0], [10.0, 20.0, 30.0, 1.0]];
        let camera = Camera { matrix, near: 0.5, far: 1000.0, fov_degrees: 90.0, aspect: 1.0 };
        let [view, projection] = camera.matrices().unwrap();
        let through = |p: [f32; 4], m: &[f32; 16]| -> [f32; 4] { std::array::from_fn(|j| (0..4).map(|i| p[i] * m[4 * i + j]).sum()) };
        let on_screen = |p: [f32; 3]| {
            let [x, y, z, w] = through(through([p[0], p[1], p[2], 1.0], &view), &projection);
            [x / w, y / w, z / w]
        };
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        assert!(near(on_screen([10.0, 19.5, 30.0]), [0.0, 0.0, 1.0]));
        assert!(near(on_screen([10.0, -980.0, 30.0]), [0.0, 0.0, 0.0]));
        assert!(near(on_screen([15.0, 10.0, 30.0]), [0.5, 0.0, 0.5 / 10.0 * (1000.0 - 10.0) / 999.5]));
        assert!(Camera { matrix: [[0.0; 4]; 4], ..camera }.matrices().is_none());
    }

    #[test]
    fn frames_are_shown_with_what_they_left() {
        let mut over: VecDeque<Option<u32>> = VecDeque::from([Some(1), None, Some(3)]);
        assert_eq!([over.pop_front(), over.pop_front(), over.pop_front(), over.pop_front()], [Some(Some(1)), Some(None), Some(Some(3)), None]);
    }
}

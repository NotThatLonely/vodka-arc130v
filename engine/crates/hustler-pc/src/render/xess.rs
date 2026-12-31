//! Intel's XeSS in place of the engine's own upscaler (`upscaler = xess` in the settings, or `LARP_UPSCALER=xess`).
//!
//! The engine can leave the work to AMD's FidelityFX, by four functions of a library that only the console has. They are answered here: what the
//! engine describes for that library (colour, depth, motion, jitter, sizes) is all that XeSS wants. The engine takes that way when
//! `frame_upscaler_pick_mode` says 7 ([`answers`], `engine::small`), and asks another function of its own how large it is to draw ([`render_size`]).
//!
//! Intel's library (`libxess.dll`) is not part of this program: it is loaded from the folder `xess` beside it, or `LARP_XESS_PATH`.
//!
//! Ported from vodka (GPL-3.0-or-later): `crates/larp-gpu/src/xess.rs`, and what its `dlss.rs` says of the engine's descriptions.
use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::rr;
use super::sharpen;
use super::textures::Tex;

type Handle = *mut c_void;

/// `xess_d3d12_init_params_t`.
#[repr(C)]
struct InitParams {
    output: [u32; 2],
    quality: i32,
    flags: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
}

/// `xess_d3d12_execute_params_t`.
#[repr(C)]
struct ExecuteParams {
    color: *mut c_void,
    velocity: *mut c_void,
    depth: *mut c_void,
    exposure_scale: *mut c_void,
    responsive_mask: *mut c_void,
    output: *mut c_void,
    jitter: [f32; 2],
    exposure: f32,
    reset_history: u32,
    input: [u32; 2],
    /// Where in each texture the picture begins: colour, motion, depth, mask, nothing, output.
    bases: [[u32; 2]; 6],
    descriptor_heap: *mut c_void,
    descriptor_heap_offset: u32,
}

const _: () = {
    assert!(size_of::<InitParams>() == 64);
    assert!(std::mem::offset_of!(ExecuteParams, jitter) == 48);
    assert!(std::mem::offset_of!(ExecuteParams, input) == 64);
    assert!(std::mem::offset_of!(ExecuteParams, descriptor_heap) == 120);
    assert!(size_of::<ExecuteParams>() == 136);
};

/// `xess_init_flags_t`.
const HIGH_RES_MV: u32 = 1 << 0;
const INVERTED_DEPTH: u32 = 1 << 1;
const EXPOSURE_SCALE_TEXTURE: u32 = 1 << 2;
const RESPONSIVE_PIXEL_MASK: u32 = 1 << 3;
const LDR_INPUT_COLOR: u32 = 1 << 6;
const JITTERED_MV: u32 = 1 << 7;
const ENABLE_AUTOEXPOSURE: u32 = 1 << 8;

/// `FFX_UPSCALE_ENABLE_*`, of the engine's description.
pub(super) const FFX_HDR: u32 = 1 << 0;
pub(super) const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
pub(super) const FFX_MV_JITTERED: u32 = 1 << 2;
pub(super) const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;

/// `ffxReturnCode_t`.
pub(super) const FFX_OK: u32 = 0;
const FFX_ERROR: u32 = 1;
pub(super) const FFX_UNKNOWN_DESCTYPE: u32 = 2;
pub(super) const FFX_PARAMETER: u32 = 6;

/// What a description is of: its first word.
pub(super) const CREATE_UPSCALE: u64 = 0x0001_0000;
pub(super) const DISPATCH_UPSCALE: u64 = 0x0001_0001;
const QUERY_PHASE_COUNT: u64 = 0x0001_0004;
const QUERY_JITTER_OFFSET: u64 = 0x0001_0005;
const QUERY_GPU_MEMORY: u64 = 0x0001_0008;

struct Api {
    create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    build: unsafe extern "C" fn(Handle, *mut c_void, bool, u32) -> i32,
    init: unsafe extern "C" fn(Handle, *const InitParams) -> i32,
    execute: unsafe extern "C" fn(Handle, *mut c_void, *const ExecuteParams) -> i32,
    destroy: unsafe extern "C" fn(Handle) -> i32,
    velocity_scale: unsafe extern "C" fn(Handle, f32, f32) -> i32,
    exposure_multiplier: unsafe extern "C" fn(Handle, f32) -> i32,
    logging: unsafe extern "C" fn(Handle, i32, Option<unsafe extern "C" fn(*const c_char, i32)>) -> i32,
}

static API: OnceLock<(Api, ID3D12Device)> = OnceLock::new();
/// The part of the picture's width and height the engine draws ([`draws`]).
/// (The bits of a number; none yet: 0.)
static SCALE: AtomicU32 = AtomicU32::new(0);

/// A library of Intel's: in the folder `LARP_XESS_PATH` names, or `xess` beside the program.
pub(super) fn library(name: &str) -> Result<PathBuf, String> {
    let given = std::env::var_os("LARP_XESS_PATH").filter(|p| !p.is_empty()).map(PathBuf::from);
    let folder = given.or_else(|| Some(std::env::current_exe().ok()?.parent()?.join("xess"))).ok_or("this program has no folder")?;
    let file = folder.join(name);
    if file.is_file() { Ok(file) } else { Err(format!("there is no {}", file.display())) }
}

/// Loads a library; its functions stay for good.
pub(super) fn load(file: &std::path::Path) -> Result<usize, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    let wide: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a name that ends.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if module.is_null() { Err(format!("{} does not load: {}", file.display(), std::io::Error::last_os_error())) } else { Ok(module as usize) }
}

pub(super) fn export(module: usize, name: &CStr) -> Result<usize, String> {
    // SAFETY: a library that is loaded, a name that ends.
    let f = unsafe { windows_sys::Win32::System::LibraryLoader::GetProcAddress(module as _, name.as_ptr().cast()) };
    f.map(|f| f as usize).ok_or_else(|| format!("the library has no {}", name.to_string_lossy()))
}

/// Before the engine runs: `scale` is how much of the width and height it is to draw. An error: why its own upscaler stays.
pub fn prepare(scale: f32) -> Result<(), String> {
    let device = &super::card::get().ok_or("there is no card yet")?.device;
    let module = load(&library("libxess.dll")?)?;
    // SAFETY: the library's functions, as `xess.h` and `xess_d3d12.h` have them.
    let api = unsafe {
        Api {
            create: std::mem::transmute::<usize, _>(export(module, c"xessD3D12CreateContext")?),
            build: std::mem::transmute::<usize, _>(export(module, c"xessD3D12BuildPipelines")?),
            init: std::mem::transmute::<usize, _>(export(module, c"xessD3D12Init")?),
            execute: std::mem::transmute::<usize, _>(export(module, c"xessD3D12Execute")?),
            destroy: std::mem::transmute::<usize, _>(export(module, c"xessDestroyContext")?),
            velocity_scale: std::mem::transmute::<usize, _>(export(module, c"xessSetVelocityScale")?),
            exposure_multiplier: std::mem::transmute::<usize, _>(export(module, c"xessSetExposureMultiplier")?),
            logging: std::mem::transmute::<usize, _>(export(module, c"xessSetLoggingCallback")?),
        }
    };
    // Whether the card takes it is said when a context is made.
    let mut probe: Handle = null_mut();
    // SAFETY: a device, and a place for the context.
    let result = unsafe { (api.create)(device.as_raw(), &mut probe) };
    if result < 0 || probe.is_null() {
        return Err(format!("XeSS takes no context on this card ({result})"));
    }
    // SAFETY: made just now.
    unsafe { (api.destroy)(probe) };
    draws(scale);
    let _ = API.set((api, device.clone()));
    tracing::info!(scale, "XeSS makes the picture as large as the screen");
    Ok(())
}

/// The engine is to draw this part of the width and height, for an upscaler of ours.
pub(super) fn draws(scale: f32) {
    SCALE.store(scale.clamp(1.0 / 3.0, 1.0).to_bits(), Relaxed);
}

/// The engine's upscaler is answered here, or by [`super::dlss`].
pub(crate) fn answers() -> bool {
    API.get().is_some() || super::dlss::there()
}

/// How large the engine is to draw for a picture of this size. (Whole pieces of 16 by 16, as the engine counts them.)
pub(crate) fn render_size(output: [i32; 2]) -> Option<[i32; 2]> {
    const PIECE: i32 = 16;
    let scale = Some(SCALE.load(Relaxed)).filter(|&bits| bits != 0).map(f32::from_bits)?;
    Some(output.map(|side| ((side as f32 * scale / PIECE as f32).round() as i32).clamp(1, (side / PIECE).max(1)) * PIECE))
}

/// What a context is made for.
struct Context {
    handle: Handle,
    flags: u32,
    max_render: [u32; 2],
    output: [u32; 2],
    quality: i32,
    state: Mutex<State>,
}

/// Whether the title's FSR reactive / transparency masks are passed to XeSS (`LARP_XESS_REACTIVE=0` disables).
pub(crate) fn reactive_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = !matches!(
            std::env::var("LARP_XESS_REACTIVE").ok().as_deref().map(str::trim).map(str::to_ascii_lowercase).as_deref(),
            Some("0" | "off" | "false")
        );
        if !on {
            tracing::info!("XeSS: reactive/transparency mask disabled (LARP_XESS_REACTIVE=0)");
        }
        on
    })
}

fn pre_exposure_override() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        matches!(
            std::env::var("LARP_XESS_PRE_EXPOSURE").ok().as_deref().map(str::trim).map(str::to_ascii_lowercase).as_deref(),
            Some("1" | "on" | "true")
        )
    })
}

fn valid_responsive_mask(tex: &Tex, render: [u32; 2]) -> bool {
    render[0] > 0
        && render[1] > 0
        && tex.title.dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D.0 as u32
        && tex.title.width >= u64::from(render[0])
        && tex.title.height >= render[1]
        && tex.title.depth == 1
        && tex.title.samples == 1
        && matches!(tex.format, 41 | 54 | 56 | 58 | 61 | 63)
}

#[derive(Default)]
struct State {
    /// The flags it runs with.
    runs: Option<u32>,
    /// The dispatch before this one was recorded, so what XeSS remembers is of the frame before.
    goes_on: bool,
    /// Whether a dispatch with non-zero camera jitter has succeeded yet.
    had_nonzero_jitter: bool,
}

// SAFETY: the library's context is used under `state`'s lock alone.
unsafe impl Send for Context {}
// SAFETY: as above.
unsafe impl Sync for Context {}

impl Drop for Context {
    fn drop(&mut self) {
        if let Some((api, _)) = API.get() {
            // SAFETY: made by the library; the card is through with it ([`destroy_context`]).
            unsafe { (api.destroy)(self.handle) };
        }
    }
}

/// `xess_quality_settings_t`: the one whose sizes this ratio of output to input is among.
fn preset(ratio: f32) -> i32 {
    const UP_TO: [(f32, i32); 6] = [(1.01, 106), (1.31, 105), (1.51, 104), (1.71, 103), (2.01, 102), (2.31, 101)];
    UP_TO.iter().find(|(most, _)| ratio <= *most).map_or(100, |p| p.1)
}

fn init_flags(ffx: u32, exposure: bool, mask: bool) -> u32 {
    let mut flags = 0;
    let mut set = |on: bool, flag: u32| flags |= if on { flag } else { 0 };
    set(mask, RESPONSIVE_PIXEL_MASK);
    set(ffx & FFX_HDR == 0, LDR_INPUT_COLOR);
    set(ffx & FFX_DISPLAY_RESOLUTION_MV != 0, HIGH_RES_MV);
    set(ffx & FFX_MV_JITTERED != 0, JITTERED_MV);
    set(ffx & FFX_DEPTH_INVERTED != 0, INVERTED_DEPTH);
    let given = exposure && ffx & FFX_AUTO_EXPOSURE == 0;
    set(given, EXPOSURE_SCALE_TEXTURE);
    set(!given, ENABLE_AUTOEXPOSURE);
    flags
}

unsafe extern "C" fn log(message: *const c_char, level: i32) {
    if !message.is_null() {
        // SAFETY: a text that ends.
        let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        if level >= 3 { tracing::error!("XeSS: {text}") } else { tracing::warn!("XeSS: {text}") }
    }
}

pub(super) fn read<T: Copy>(desc: *const u8, offset: usize) -> T {
    // SAFETY: a field of the engine's description, by the layout of `ffx_api.h` and `ffx_upscale.h`.
    unsafe { desc.add(offset).cast::<T>().read_unaligned() }
}

/// Says it once for each place it is called from.
macro_rules! once {
    ($($said:tt)*) => {{
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!($($said)*);
        });
    }};
}
pub(super) use once;

/// `ffxCreateContext(context, description, allocator)`.
extern "system" fn create_context(context: *mut *mut Context, desc: *const u8, _: usize) -> u32 {
    let (false, false, Some((api, device))) = (context.is_null(), desc.is_null(), API.get()) else { return FFX_PARAMETER };
    if read::<u64>(desc, 0) != CREATE_UPSCALE {
        return FFX_UNKNOWN_DESCTYPE;
    }
    let (flags, max_render, output): (u32, [u32; 2], [u32; 2]) = (read(desc, 0x10), read(desc, 0x14), read(desc, 0x1C));
    let mut handle: Handle = null_mut();
    // SAFETY: a device, and a place for the context.
    let made = unsafe { (api.create)(device.as_raw(), &mut handle) };
    if made < 0 || handle.is_null() {
        tracing::error!("XeSS: there is no context for {max_render:?} to {output:?} ({made})");
        return FFX_ERROR;
    }
    let ratio = output[0] as f32 / max_render[0].max(1) as f32;
    let quality = preset(ratio.max(output[1] as f32 / max_render[1].max(1) as f32));
    // (The programs for what the first dispatch most likely asks, before a frame waits for them.)
    let likely = init_flags(flags, flags & FFX_AUTO_EXPOSURE == 0, true);
    // SAFETY: the context of just now, and a function that is always there.
    let built = unsafe {
        (api.logging)(handle, 2, Some(log));
        (api.build)(handle, null_mut(), true, likely)
    };
    tracing::info!("XeSS: from {max_render:?} at the most to {output:?}, quality {quality}, the engine's flags {flags:#x}; its programs: {built}");
    let made = Context { handle, flags, max_render, output, quality, state: Mutex::default() };
    // SAFETY: the engine's place for it.
    unsafe { context.write(Arc::into_raw(Arc::new(made)).cast_mut()) };
    FFX_OK
}

/// `ffxDestroyContext(context, allocator)`. The engine makes everything of a picture's size anew then, and has waited for the card before.
extern "system" fn destroy_context(context: *mut *mut Context, _: usize) -> u32 {
    if context.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the engine's place, with what `create_context` wrote; it gives it back once.
    let it = unsafe { context.replace(null_mut()) };
    if it.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: as above.
    drop(unsafe { Arc::from_raw(it.cast_const()) });
    FFX_OK
}

/// The number FSR moves its picture by (`ffx_fsr3upscaler.cpp`, `halton`).
fn halton(index: i32, base: i32) -> f32 {
    let (mut f, mut result, mut left) = (1.0f32, 0.0f32, index);
    while left > 0 {
        f /= base as f32;
        result += f * (left % base) as f32;
        left /= base;
    }
    result
}

/// `ffxQuery(context, description)`.
extern "system" fn query(_: usize, desc: *const u8) -> u32 {
    if desc.is_null() {
        return FFX_PARAMETER;
    }
    match read::<u64>(desc, 0) {
        QUERY_PHASE_COUNT => {
            let ([render, output], out): ([u32; 2], *mut i32) = (read(desc, 0x10), read(desc, 0x18));
            if render == 0 || out.is_null() {
                return FFX_PARAMETER;
            }
            // SAFETY: the engine's place for it.
            unsafe { out.write(super::rr::places((8.0 * (output as f32 / render as f32).powi(2)) as i32)) };
        }
        QUERY_JITTER_OFFSET => {
            let ([index, count], [x, y]): ([i32; 2], [*mut f32; 2]) = (read(desc, 0x10), read(desc, 0x18));
            if count <= 0 || x.is_null() || y.is_null() {
                return FFX_PARAMETER;
            }
            let i = index.rem_euclid(count) + 1;
            // SAFETY: the engine's places for them.
            unsafe {
                x.write(halton(i, 2) - 0.5);
                y.write(halton(i, 3) - 0.5);
            }
        }
        QUERY_GPU_MEMORY => {
            let out: *mut [u64; 2] = read(desc, 0x10);
            if out.is_null() {
                return FFX_PARAMETER;
            }
            // SAFETY: the engine's place for it.
            unsafe { out.write_unaligned([0; 2]) };
        }
        _ => return FFX_UNKNOWN_DESCTYPE,
    }
    FFX_OK
}

/// What the engine says of a frame it wants to have larger.
#[derive(Clone, Copy, Debug)]
pub(super) struct Asked {
    /// Its objects: colour, depth, motion, output; and those it need not have: exposure, reactive mask, composition mask.
    pub(super) needed: [usize; 4],
    pub(super) besides: [usize; 3],
    pub(super) jitter: [f32; 2],
    pub(super) motion_scale: [f32; 2],
    pub(super) render: [u32; 2],
    pub(super) output: [u32; 2],
    pub(super) pre_exposure: f32,
    pub(super) reset: bool,
    /// The camera's: how near and far it sees, and how wide.
    pub(super) planes: [f32; 2],
    pub(super) fov: f32,
}

impl Asked {
    pub(super) fn of(desc: *const u8) -> Asked {
        // (A resource is described in 0x30 bytes, its object first.)
        let [color, depth, motion, exposure, mask, composition, output] = [0x18, 0x48, 0x78, 0xA8, 0xD8, 0x108, 0x138].map(|at| read::<usize>(desc, at));
        Asked {
            needed: [color, depth, motion, output],
            besides: [exposure, mask, composition],
            jitter: read(desc, 0x168),
            motion_scale: read(desc, 0x170),
            render: read(desc, 0x178),
            output: read(desc, 0x180),
            pre_exposure: read(desc, 0x194),
            reset: read::<u8>(desc, 0x198) != 0,
            planes: read(desc, 0x19C),
            fov: read(desc, 0x1A4),
        }
    }
}

static DONE: AtomicU64 = AtomicU64::new(0);
static LEFT_OUT: AtomicU64 = AtomicU64::new(0);

/// `ffxDispatch(context, description)`: XeSS, in a list of its own where the engine's stands.
extern "system" fn dispatch(context: *const *const Context, desc: *const u8) -> u32 {
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if read::<u64>(desc, 0) != DISPATCH_UPSCALE {
        return FFX_UNKNOWN_DESCTYPE;
    }
    // SAFETY: the engine's place, with what `create_context` wrote; it is alive until the engine gives it back.
    let Some(context) = (unsafe { context.read().as_ref() }) else { return FFX_PARAMETER };
    let asked = Asked::of(desc);
    let recorded = super::hooks::upscale(read(desc, 0x10), &asked, &|_, _| None, &|list, textures| context.record(list, &asked, textures));
    if !recorded {
        context.state.lock().unwrap_or_else(|e| e.into_inner()).goes_on = false;
    }
    dispatched(recorded)
}

/// What the engine hears of it, and the log.
pub(super) fn dispatched(recorded: bool) -> u32 {
    if recorded { &DONE } else { &LEFT_OUT }.fetch_add(1, Relaxed);
    if recorded { FFX_OK } else { FFX_ERROR }
}

/// The engine's textures for a dispatch, as [`Asked`] has them.
pub(super) struct Textures {
    pub(super) needed: [Arc<Tex>; 4],
    pub(super) besides: [Option<Arc<Tex>>; 3],
    /// What Ray Reconstruction wants besides, or why it cannot make this picture. None: nobody asks it to.
    pub(super) rays: Option<Result<rr::Plan, String>>,
}

impl Context {
    /// Records it into a list of ours, in which all textures are at home.
    fn record(&self, list: &ID3D12GraphicsCommandList7, asked: &Asked, textures: &Textures) {
        let Some((api, device)) = API.get() else { return };
        super::xefg::keep(device, list, asked, &textures.needed[1], &textures.needed[2]);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let goes_on = std::mem::take(&mut state.goes_on);
        if asked.output != self.output || asked.render.contains(&0) || (0..2).any(|i| asked.render[i] > self.max_render[i]) {
            return once!("XeSS: {:?} to {:?} is not what the context is for ({:?} to {:?})", asked.render, asked.output, self.max_render, self.output);
        }
        let exposure = textures.besides[0].as_ref().map_or(null_mut(), |t| t.resource.as_raw());
        let chosen_mask = if reactive_enabled() {
            textures.besides[1]
                .as_ref()
                .filter(|t| valid_responsive_mask(t, asked.render))
                .or_else(|| textures.besides[2].as_ref().filter(|t| valid_responsive_mask(t, asked.render)))
        } else {
            None
        };
        let mask = chosen_mask.map_or(null_mut(), |t| t.resource.as_raw());
        let flags = match state.runs {
            Some(flags) => flags,
            None => {
                let flags = init_flags(self.flags, !exposure.is_null(), !mask.is_null());
                let params = InitParams {
                    output: self.output,
                    quality: self.quality,
                    flags,
                    creation_node_mask: 1,
                    visible_node_mask: 1,
                    temp_buffer_heap: null_mut(),
                    buffer_heap_offset: 0,
                    temp_texture_heap: null_mut(),
                    texture_heap_offset: 0,
                    pipeline_library: null_mut(),
                };
                // SAFETY: a context of the library's; the parameters live for the call.
                let result = unsafe { (api.init)(self.handle, &params) };
                if result < 0 {
                    return once!("XeSS does not begin: {result}");
                }
                let formats = textures.needed.each_ref().map(|t| t.format);
                let mask_info = chosen_mask.map(|t| (t.format, t.title.width, t.title.height));
                tracing::info!("XeSS begins with {flags:#x} ({result}): {asked:?}; formats of colour, depth, motion, output: {formats:?}; responsive_mask: {mask_info:?}");
                state.runs = Some(flags);
                flags
            }
        };
        if flags & EXPOSURE_SCALE_TEXTURE != 0 && exposure.is_null() {
            return once!("XeSS: what it began with (flags {flags:#x}) is not there any more");
        }
        let nonzero_jitter = (asked.jitter[0].is_finite() && asked.jitter[0] != 0.0) || (asked.jitter[1].is_finite() && asked.jitter[1] != 0.0);
        let jitter_started = nonzero_jitter && !state.had_nonzero_jitter;
        let reset_history = asked.reset || !goes_on || !state.had_nonzero_jitter || jitter_started;
        let [color, depth, motion, out] = textures.needed.each_ref();
        // (Made in a texture of ours if the player wants it sharpened from there into the engine's.)
        let between = sharpen::between(device, out, self.output);
        let output = between.as_ref().unwrap_or(&out.resource);
        let [color, depth, motion] = [color, depth, motion].map(|t| t.resource.as_raw());
        let params = ExecuteParams {
            color,
            velocity: motion,
            depth,
            exposure_scale: if flags & EXPOSURE_SCALE_TEXTURE != 0 { exposure } else { null_mut() },
            responsive_mask: if flags & RESPONSIVE_PIXEL_MASK != 0 { mask } else { null_mut() },
            output: output.as_raw(),
            jitter: asked.jitter,
            exposure: 1.0,
            reset_history: u32::from(reset_history),
            input: asked.render,
            bases: [[0; 2]; 6],
            descriptor_heap: null_mut(),
            descriptor_heap_offset: 0,
        };
        let one = |v: f32| if v.is_finite() && v != 0.0 { v } else { 1.0 };
        let exposed = if (flags & ENABLE_AUTOEXPOSURE != 0) && !pre_exposure_override() {
            1.0
        } else if asked.pre_exposure.is_finite() && asked.pre_exposure > 0.0 {
            1.0 / asked.pre_exposure
        } else {
            1.0
        };
        let read_inputs = [
            color,
            depth,
            motion,
            if flags & EXPOSURE_SCALE_TEXTURE != 0 { exposure } else { null_mut() },
            if flags & RESPONSIVE_PIXEL_MASK != 0 { mask } else { null_mut() },
        ];
        bracket_reads(list, &read_inputs, output.as_raw(), true);
        written(list, output, true);
        // SAFETY: a context that has begun, an open list, and textures in the layouts XeSS wants, which the list's recorder keeps.
        let result = unsafe {
            (api.velocity_scale)(self.handle, one(asked.motion_scale[0]), one(asked.motion_scale[1]));
            (api.exposure_multiplier)(self.handle, exposed);
            (api.execute)(self.handle, list.as_raw(), &params)
        };
        bracket_reads(list, &read_inputs, output.as_raw(), false);
        match &between {
            Some(from) if result >= 0 => sharpen::record(device, list, from, out, self.output, self.flags & FFX_HDR != 0),
            _ => written(list, output, false),
        }
        if result < 0 {
            return once!("XeSS: a frame failed: {result}");
        }
        if nonzero_jitter {
            state.had_nonzero_jitter = true;
        }
        state.goes_on = true;
    }
}

/// Transitions XeSS read inputs between `COMMON` and `SHADER_RESOURCE` around `xessD3D12Execute`.
fn bracket_reads(list: &ID3D12GraphicsCommandList7, inputs: &[*mut c_void; 5], output: *mut c_void, now: bool) {
    let mut raws = [null_mut::<c_void>(); 5];
    let mut n = 0usize;
    for &raw in inputs {
        if !raw.is_null() && raw != output && !raws[..n].contains(&raw) {
            raws[n] = raw;
            n += 1;
        }
    }
    if n == 0 {
        return;
    }
    let ways = [
        (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_LAYOUT_COMMON),
        (D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_SHADER_RESOURCE, D3D12_BARRIER_LAYOUT_SHADER_RESOURCE),
    ];
    let (from, to) = if now { (ways[0], ways[1]) } else { (ways[1], ways[0]) };
    let mut barriers = std::array::from_fn::<_, 5, _>(|_| D3D12_TEXTURE_BARRIER::default());
    for i in 0..n {
        barriers[i] = D3D12_TEXTURE_BARRIER {
            SyncBefore: from.0,
            SyncAfter: to.0,
            AccessBefore: from.1,
            AccessAfter: to.1,
            LayoutBefore: from.2,
            LayoutAfter: to.2,
            // SAFETY: borrowed COM pointer kept alive by `Recorder::aside` for the life of `list`.
            pResource: unsafe { std::mem::transmute::<*mut c_void, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(raws[i]) },
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        };
    }
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: n as u32,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: barriers.as_ptr() },
    };
    // SAFETY: `barriers` lives for the call and every resource is pinned on `list`.
    unsafe { list.Barrier(&[group]) };
}

/// From where textures are at home to where shaders write, or back.
pub(super) fn written(list: &ID3D12GraphicsCommandList7, texture: &ID3D12Resource, now: bool) {
    let ways = [
        (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_LAYOUT_COMMON),
        (D3D12_BARRIER_SYNC_ALL_SHADING, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS, D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS),
    ];
    let (from, to) = if now { (ways[0], ways[1]) } else { (ways[1], ways[0]) };
    let barrier = D3D12_TEXTURE_BARRIER {
        SyncBefore: from.0,
        SyncAfter: to.0,
        AccessBefore: from.1,
        AccessAfter: to.1,
        LayoutBefore: from.2,
        LayoutAfter: to.2,
        // SAFETY: lent for the call.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    };
    let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &barrier } };
    // SAFETY: the barrier lives for the call.
    unsafe { list.Barrier(&[group]) };
}

/// What answers a function of the console's library, by its name; none where no upscaler of ours is in use.
pub(crate) fn function(name: &str) -> Option<usize> {
    use super::dlss;
    answers().then_some(())?;
    match (name, dlss::there()) {
        ("ffxCreateContext", false) => Some(create_context as *const () as usize),
        ("ffxCreateContext", true) => Some(dlss::create_context as *const () as usize),
        ("ffxDestroyContext", false) => Some(destroy_context as *const () as usize),
        ("ffxDestroyContext", true) => Some(dlss::destroy_context as *const () as usize),
        ("ffxQuery", _) => Some(query as *const () as usize),
        ("ffxDispatch", false) => Some(dispatch as *const () as usize),
        ("ffxDispatch", true) => Some(dlss::dispatch as *const () as usize),
        _ => None,
    }
}

pub(super) fn line() -> String {
    if !answers() {
        return "no upscaler of ours is in use".into();
    }
    let who = if super::dlss::there() { "DLSS" } else { "XeSS" };
    let rays = rr::line().map(|line| format!("; {line}")).unwrap_or_default();
    format!("{who}: {} frames made larger, {} left out since the last line{rays}", DONE.swap(0, Relaxed), LEFT_OUT.swap(0, Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_is_asked_for_what_the_engine_says() {
        // (The engine's 0x29: HDR, depth from far to near, exposure found by the upscaler.)
        assert_eq!(init_flags(0x29, true, false), INVERTED_DEPTH | ENABLE_AUTOEXPOSURE);
        assert_eq!(init_flags(FFX_DEPTH_INVERTED, true, true), LDR_INPUT_COLOR | INVERTED_DEPTH | EXPOSURE_SCALE_TEXTURE | RESPONSIVE_PIXEL_MASK);
        assert_eq!([1.0, 1.5, 2.0, 3.0].map(preset), [106, 104, 102, 100]);
        assert_eq!([halton(1, 2), halton(2, 2), halton(3, 2), halton(1, 3)], [0.5, 0.25, 0.75, 1.0 / 3.0]);
        let null: *const u8 = std::ptr::null();
        assert_eq!(query(0, null), FFX_PARAMETER);
    }
}

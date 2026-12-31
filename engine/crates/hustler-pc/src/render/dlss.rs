//! NVIDIA's DLSS in place of the engine's own upscaler, on NVIDIA's cards (`upscaler = dlss` in the settings, or `LARP_UPSCALER=dlss`).
//!
//! It answers the same functions of AMD's library as [`super::xess`], with what that reads out of the engine's descriptions. NVIDIA's core (NGX) is
//! called by pointer, in the driver's own library. The model (`nvngx_dlss.dll`) is not part of this program: it is looked for in the folder `dlss`
//! beside it, or `LARP_DLSS_PATH`.
//!
//! With DLSS there is Ray Reconstruction (`nvngx_dlssd.dll`, `ray_reconstruction = on`, `LARP_RR=1`): it makes the picture larger too, and takes the
//! noise out of what rays lit in it, with what [`super::rr`] tells it of the surfaces. What it cannot make DLSS makes.
//!
//! Ported from Hustler V1 (`crates/hustler-pc/src/render/dlss.rs`), which has it from larp-dilih 1.2.2; that a feature stays when the engine makes its
//! upscaler anew, and that DLSS is not to look for the exposure itself, and Ray
//! Reconstruction, from Hustler v2.1 (`crates/hustler-pc/src/upscaler/dlss.rs`; all GPL-3.0).
use std::ffi::{CStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12GraphicsCommandList7, ID3D12Resource};
use windows::core::Interface;

use super::recorder::Renderer;
use super::rr;
use super::sharpen;
use super::xess::{self, Asked, Textures, export, load, once, read};

// `nvsdk_ngx_defs.h`.
const VERSION_API: u32 = 0x15;
const ENGINE_CUSTOM: i32 = 0;
const SUPER_SAMPLING: i32 = 1;
const RAY_RECONSTRUCTION: i32 = 13;
/// What this program is called there (Streamline gets the same, [`super::streamline`]).
pub(super) const PROJECT_ID: &CStr = c"6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10";
pub(super) const ENGINE_VERSION: &CStr = c"1.0";

pub(super) fn succeeded(result: u32) -> bool {
    result & 0xFFF0_0000 != 0xBAD0_0000
}

// The core's functions (`nvsdk_ngx.h`).
type Init = unsafe extern "C" fn(*const u8, i32, *const u8, *const u16, *mut c_void, u32, *const CommonInfo) -> u32;
type GetParams = unsafe extern "C" fn(*mut *mut Params) -> u32;
type DestroyParams = unsafe extern "C" fn(*mut Params) -> u32;
type CreateFeature = unsafe extern "C" fn(*mut c_void, i32, *mut Params, *mut *mut c_void) -> u32;
type EvaluateFeature = unsafe extern "C" fn(*mut c_void, *const c_void, *const Params, *const c_void) -> u32;
type ReleaseFeature = unsafe extern "C" fn(*mut c_void) -> u32;
type Log = unsafe extern "C" fn(*const u8, u32, i32);

/// `NVSDK_NGX_FeatureCommonInfo`.
#[repr(C)]
struct CommonInfo {
    paths: *const *const u16,
    path_count: u32,
    internal: *mut c_void,
    log: Option<Log>,
    log_level: u32,
    other_sinks_off: bool,
}

/// `NVSDK_NGX_Parameter`: a C++ object, its table of functions first.
#[repr(C)]
pub(super) struct Params {
    table: *const usize,
}

/// Where the functions we use are in that table. Declared are `Set` for u64, f32, f64, u32, i32, D3D11's and D3D12's resources and a pointer, then `Get`
/// for the same. Which way round a core has those of one name is found out ([`probe`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    set_u32: usize,
    set_i32: usize,
    set_f32: usize,
    set_resource: usize,
    set_place: usize,
    get_u32: usize,
    pub(super) get_i32: usize,
    get_f32: usize,
}

const LAYOUTS: [Layout; 2] = [
    // (Microsoft's compiler has them the other way round.)
    Layout { set_u32: 4, set_i32: 3, set_f32: 6, set_resource: 1, set_place: 0, get_u32: 12, get_i32: 11, get_f32: 14 },
    Layout { set_u32: 3, set_i32: 4, set_f32: 1, set_resource: 6, set_place: 7, get_u32: 11, get_i32: 12, get_f32: 9 },
];

/// Parameters of the core's, and how their table is laid out.
#[derive(Clone, Copy)]
pub(super) struct Map {
    pub(super) params: *mut Params,
    pub(super) layout: Layout,
}

impl Map {
    fn slot(&self, index: usize) -> usize {
        // SAFETY: parameters that live; every index of ours is within the table's 17.
        unsafe { (*self.params).table.add(index).read() }
    }

    pub(super) fn set_u32(&self, name: &CStr, value: u32) {
        // SAFETY: the function at that place, with a name that ends.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const u8, u32)>(self.slot(self.layout.set_u32))(self.params, name.as_ptr().cast(), value) };
    }

    pub(super) fn set_i32(&self, name: &CStr, value: i32) {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const u8, i32)>(self.slot(self.layout.set_i32))(self.params, name.as_ptr().cast(), value) };
    }

    pub(super) fn set_f32(&self, name: &CStr, value: f32) {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const u8, f32)>(self.slot(self.layout.set_f32))(self.params, name.as_ptr().cast(), value) };
    }

    pub(super) fn set_resource(&self, name: &CStr, value: *mut c_void) {
        // SAFETY: as above. (The core holds no reference to it.)
        unsafe {
            std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const u8, *mut c_void)>(self.slot(self.layout.set_resource))(self.params, name.as_ptr().cast(), value)
        };
    }

    pub(super) fn set_place(&self, name: &CStr, value: *const c_void) {
        // SAFETY: as above. (It is looked at when the feature is run.)
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut Params, *const u8, *const c_void)>(self.slot(self.layout.set_place))(self.params, name.as_ptr().cast(), value) };
    }

    /// The four bytes a `Get` gives.
    pub(super) fn get(&self, index: usize, name: &CStr) -> Option<u32> {
        let mut out = 0u64;
        // SAFETY: as above, and room for the widest of them.
        let result = unsafe {
            std::mem::transmute::<usize, unsafe extern "C" fn(*const Params, *const u8, *mut u64) -> u32>(self.slot(index))(self.params, name.as_ptr().cast(), &mut out)
        };
        succeeded(result).then_some(out as u32)
    }
}

pub(super) struct Ngx {
    pub(super) allocate: GetParams,
    /// Parameters that say what the card and its driver can do.
    pub(super) can: GetParams,
    pub(super) destroy: DestroyParams,
    pub(super) create: CreateFeature,
    pub(super) evaluate: EvaluateFeature,
    pub(super) release: ReleaseFeature,
    pub(super) layout: Layout,
    /// NVIDIA's models: for a picture made larger, for one that is only made smooth (DLAA), and Ray Reconstruction's.
    models: [u32; 3],
}

static NGX: OnceLock<Ngx> = OnceLock::new();

/// NVIDIA's core, once it has begun. One at a time calls it: who has [`state`].
pub(super) fn core() -> Result<&'static Ngx, String> {
    NGX.get().ok_or_else(|| "DLSS is not there".into())
}

/// DLSS answers the engine.
pub(super) fn there() -> bool {
    NGX.get().is_some()
}

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Where the driver has its core, as NVIDIA's own loader looks for it (`nvsdk_ngx_loader.h`).
fn cores() -> impl Iterator<Item = PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    const PLACES: [(&str, &str); 3] = [
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\Parameters\NGXCore", "NGXPath"),
        (r"SYSTEM\CurrentControlSet\Services\nvlddmkm\NGXCore", "NGXPath"),
        (r"SOFTWARE\NVIDIA Corporation\Global\NGXCore", "FullPath"),
    ];
    PLACES.into_iter().filter_map(|(key, value)| {
        let (key, value, mut text) = (wide(key), wide(value), [0u16; 1024]);
        let mut bytes = size_of_val(&text) as u32;
        // SAFETY: names that end, and room for so many bytes.
        let done = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, null_mut(), text.as_mut_ptr().cast(), &mut bytes) };
        (done == 0).then(|| PathBuf::from(String::from_utf16_lossy(text.split(|&c| c == 0).next().unwrap_or_default())).join("_nvngx.dll"))
    })
}

/// The core's own words (`LARP_DLSS_LOG=1`).
unsafe extern "C" fn says(message: *const u8, _: u32, _: i32) {
    if !message.is_null() {
        // SAFETY: a text that ends.
        tracing::info!("DLSS: NGX: {}", unsafe { CStr::from_ptr(message.cast()) }.to_string_lossy().trim_end());
    }
}

/// How the core lays out its parameters: a whole number and a real one are written into some, and read again.
fn probe(allocate: GetParams, destroy: DestroyParams) -> Option<Layout> {
    LAYOUTS.into_iter().find(|&layout| {
        let mut params = null_mut();
        // SAFETY: the core's function, and a place for the answer.
        if !succeeded(unsafe { allocate(&mut params) }) || params.is_null() {
            return false;
        }
        let map = Map { params, layout };
        map.set_u32(c"larp.probe.u32", 0x1234_5678);
        map.set_f32(c"larp.probe.f32", 2.5);
        let same = map.get(layout.get_u32, c"larp.probe.u32") == Some(0x1234_5678) && map.get(layout.get_f32, c"larp.probe.f32") == Some(2.5f32.to_bits());
        // SAFETY: made just now.
        unsafe { destroy(params) };
        same
    })
}

/// Which of NVIDIA's models: the number of its letter. `LARP_DLSS_PRESET` and `LARP_RR_PRESET` name another than the usual one (`default`: the
/// driver chooses).
fn preset(asked: Option<&str>, usual: u8) -> u32 {
    let number = |letter: u8| u32::from(letter - b'A') + 1;
    let asked = asked.unwrap_or_default().trim().to_ascii_uppercase();
    match (asked.parse(), asked.as_bytes()) {
        (Ok(n), _) => n,
        (_, [letter @ b'A'..=b'O']) => number(*letter),
        (_, b"DEFAULT") => 0,
        _ => number(usual),
    }
}

/// Where NVIDIA's model is.
pub(super) fn folder() -> PathBuf {
    let given = std::env::var_os("LARP_DLSS_PATH").filter(|p| !p.is_empty()).map(PathBuf::from);
    given.or_else(|| Some(std::env::current_exe().ok()?.parent()?.join("dlss"))).unwrap_or_else(|| "dlss".into())
}

/// Before the engine runs: `scale` is how much of the width and height it is to draw. An error: why its own upscaler stays.
pub fn prepare(scale: f32) -> Result<(), String> {
    let device = &super::card::get().ok_or("there is no card yet")?.device;
    let folder = folder();
    let rays = begin(device, &folder)?;
    xess::draws(scale);
    // (Whether it is used the player may change at any time; what the engine's programs are watched for is settled before it runs.)
    if let Err(why) = rays.and_then(|()| rr::start(device)) {
        tracing::warn!("DLSS: there is no Ray Reconstruction in this run: {why}");
    }
    tracing::info!(scale, "DLSS makes the picture as large as the screen");
    Ok(())
}

/// The answer: whether there is Ray Reconstruction besides DLSS, or why not.
fn begin(device: &ID3D12Device, folder: &Path) -> Result<Result<(), String>, String> {
    let model = |name: &str| if folder.join(name).is_file() { Ok(()) } else { Err(format!("there is no {}", folder.join(name).display())) };
    model("nvngx_dlss.dll")?;
    let core = cores().find(|file| file.is_file()).ok_or("the driver has no NGX")?;
    let module = load(&core)?;
    macro_rules! f {
        ($name:literal, $of:ty) => {
            // SAFETY: the core's function, as `nvsdk_ngx.h` has it.
            unsafe { std::mem::transmute::<usize, $of>(export(module, $name)?) }
        };
    }
    let (init, can) = (f!(c"NVSDK_NGX_D3D12_Init_ProjectID", Init), f!(c"NVSDK_NGX_D3D12_GetCapabilityParameters", GetParams));
    let (allocate, destroy) = (f!(c"NVSDK_NGX_D3D12_AllocateParameters", GetParams), f!(c"NVSDK_NGX_D3D12_DestroyParameters", DestroyParams));
    // (For good: the core looks there later too.)
    let paths: &'static [*const u16; 1] = Box::leak(Box::new([wide(folder).leak().as_ptr()]));
    let speaks = std::env::var("LARP_DLSS_LOG").is_ok_and(|v| v.trim() == "1");
    let info: &'static CommonInfo = Box::leak(Box::new(CommonInfo {
        paths: paths.as_ptr(),
        path_count: 1,
        internal: null_mut(),
        log: speaks.then_some(says as Log),
        log_level: speaks.into(),
        other_sinks_off: false,
    }));
    let data = wide(std::env::temp_dir());
    // SAFETY: texts that end, a live device, and what must stay for good does.
    let began = unsafe { init(PROJECT_ID.as_ptr().cast(), ENGINE_CUSTOM, ENGINE_VERSION.as_ptr().cast(), data.as_ptr(), device.as_raw(), VERSION_API, info) };
    if !succeeded(began) {
        return Err(format!("NGX does not begin ({began:#x})"));
    }
    let layout = probe(allocate, destroy).ok_or("NGX lays its parameters out in a way nobody knows")?;
    let mut params = null_mut();
    // SAFETY: the core's function, and a place for the answer.
    if !succeeded(unsafe { can(&mut params) }) || params.is_null() {
        return Err("NGX does not say what it can do".into());
    }
    let map = Map { params, layout };
    let [is, why, rays_are, why_not] =
        [c"SuperSampling.Available", c"SuperSampling.FeatureInitResult", c"SuperSamplingDenoising.Available", c"SuperSamplingDenoising.FeatureInitResult"]
            .map(|name| map.get(layout.get_i32, name).unwrap_or(0));
    // SAFETY: made just now.
    unsafe { destroy(params) };
    if is != 1 {
        return Err(format!("this card or its driver has no DLSS ({why:#x})"));
    }
    // (M is made for smaller pictures, K for the whole size. F is the newest of Ray Reconstruction's: there are D, E and F.)
    let models = [("LARP_DLSS_PRESET", b'M'), ("LARP_DLSS_PRESET", b'K'), ("LARP_RR_PRESET", b'F')].map(|(name, usual)| preset(std::env::var(name).ok().as_deref(), usual));
    let (create, evaluate) = (f!(c"NVSDK_NGX_D3D12_CreateFeature", CreateFeature), f!(c"NVSDK_NGX_D3D12_EvaluateFeature", EvaluateFeature));
    let release = f!(c"NVSDK_NGX_D3D12_ReleaseFeature", ReleaseFeature);
    let _ = NGX.set(Ngx { allocate, can, destroy, create, evaluate, release, layout, models });
    let rays = if rays_are == 1 { Ok(()) } else { Err(format!("this card or its driver has none ({why_not:#x})")) };
    Ok(model("nvngx_dlssd.dll").and(rays))
}

/// What a feature (NVIDIA's name for one that is made) is for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct For {
    /// Ray Reconstruction, and not DLSS alone.
    rays: bool,
    /// The largest picture it gets. (Ray Reconstruction wants every picture to be as large as that.)
    drawn: [u32; 2],
    output: [u32; 2],
    flags: i32,
}

struct Feature {
    of: For,
    handle: *mut c_void,
    params: *mut Params,
    /// The camera of the picture Ray Reconstruction gets: it looks here for it when it is run.
    camera: Box<[[[f32; 4]; 4]; 2]>,
}

impl Drop for Feature {
    fn drop(&mut self) {
        if let Some(ngx) = NGX.get() {
            // SAFETY: the core's own, which the card is through with; only the one with [`STATE`] drops any.
            unsafe {
                (ngx.release)(self.handle);
                (ngx.destroy)(self.params);
            }
        }
    }
}

/// Making a feature takes a second. The engine makes its upscaler anew with every loading screen and cutscene, so these are nobody's but ours: DLSS, and
/// Ray Reconstruction (whose pictures DLSS makes where nothing is known of the surfaces).
pub(super) struct State {
    features: [Option<Feature>; 2],
    /// Those the card may still have in a list, and since when.
    old: Vec<(Instant, Feature)>,
    /// What there can be none for: not tried again with every picture.
    refused: [Option<For>; 2],
    /// Which of the two made the picture before this one: what it remembers is of that.
    goes_on: Option<usize>,
}

// SAFETY: the core's functions may be called on any thread, by one at a time: whoever has [`STATE`].
unsafe impl Send for State {}

static STATE: Mutex<State> = Mutex::new(State { features: [None, None], old: Vec::new(), refused: [None; 2], goes_on: None });

pub(super) fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the engine made its upscaler for.
pub(super) struct Context {
    flags: u32,
    max_render: [u32; 2],
}

/// `ffxCreateContext(context, description, allocator)`.
pub(super) extern "system" fn create_context(context: *mut *mut Context, desc: *const u8, _: usize) -> u32 {
    if context.is_null() || desc.is_null() {
        return xess::FFX_PARAMETER;
    }
    if read::<u64>(desc, 0) != xess::CREATE_UPSCALE {
        return xess::FFX_UNKNOWN_DESCTYPE;
    }
    let made = Context { flags: read(desc, 0x10), max_render: read(desc, 0x14) };
    rr::anew("the engine makes its upscaler");
    tracing::info!("DLSS: the engine makes its upscaler, from {:?} at the most, its flags {:#x}", made.max_render, made.flags);
    // SAFETY: the engine's place for it.
    unsafe { context.write(Box::into_raw(Box::new(made))) };
    xess::FFX_OK
}

/// `ffxDestroyContext(context, allocator)`.
pub(super) extern "system" fn destroy_context(context: *mut *mut Context, _: usize) -> u32 {
    if context.is_null() {
        return xess::FFX_PARAMETER;
    }
    // SAFETY: the engine's place, with what `create_context` wrote; it gives it back once.
    let it = unsafe { context.replace(null_mut()) };
    if it.is_null() {
        return xess::FFX_PARAMETER;
    }
    rr::anew("the engine gives its upscaler up");
    // SAFETY: as above.
    drop(unsafe { Box::from_raw(it) });
    xess::FFX_OK
}

/// `ffxDispatch(context, description)`: DLSS, in a list of its own where the engine's stands.
pub(super) extern "system" fn dispatch(context: *const *const Context, desc: *const u8) -> u32 {
    if context.is_null() || desc.is_null() {
        return xess::FFX_PARAMETER;
    }
    if read::<u64>(desc, 0) != xess::DISPATCH_UPSCALE {
        return xess::FFX_UNKNOWN_DESCTYPE;
    }
    // SAFETY: the engine's place, with what `create_context` wrote; it is alive until the engine gives it back.
    let Some(context) = (unsafe { context.read().as_ref() }) else { return xess::FFX_PARAMETER };
    rr::wants(crate::settings::ray_reconstruction());
    let (asked, milliseconds) = (Asked::of(desc), read::<f32>(desc, 0x190));
    let plan = |r: &Renderer, textures: &Textures| rr::on().then(|| planned(context, r, &asked, textures));
    let recorded = super::hooks::upscale(read(desc, 0x10), &asked, &plan, &|list, textures| {
        if let Some(card) = super::card::get() {
            super::xefg::keep(&card.device, list, &asked, &textures.needed[1], &textures.needed[2]);
        }
        if let Err(why) = record(context, list, &asked, textures, milliseconds) {
            once!("DLSS: {why}: {asked:?}");
        }
    });
    if !recorded {
        state().goes_on = None;
    }
    xess::dispatched(recorded)
}

/// `NVSDK_NGX_DLSS_Feature_Flags`. That the engine wants the exposure looked for is left out: DLSS makes dark and lit squares in the sun's shadows then.
fn feature_flags(ffx: u32) -> i32 {
    let is = |flag: u32| ffx & flag != 0;
    let all = [(is(xess::FFX_HDR), 0), (!is(xess::FFX_DISPLAY_RESOLUTION_MV), 1), (is(xess::FFX_MV_JITTERED), 2), (is(xess::FFX_DEPTH_INVERTED), 3)];
    all.into_iter().map(|(yes, bit)| i32::from(yes) << bit).sum()
}

/// `NVSDK_NGX_PerfQuality_Value` for the part of the output's width that is drawn. (Which is in whole pieces of 16, so a little off its mode's. Ultra
/// quality some versions refuse: it is quality for them.)
fn quality(drawn: u32, output: u32) -> i32 {
    match drawn as f32 / output.max(1) as f32 {
        part if part >= 0.98 => 5,
        part if part >= 0.65 => 2,
        part if part >= 0.57 => 1,
        part if part >= 0.49 => 0,
        _ => 3,
    }
}

/// What Ray Reconstruction wants of this picture.
fn planned(context: &Context, r: &Renderer, asked: &Asked, textures: &Textures) -> Result<rr::Plan, String> {
    let is = |flag: u32| context.flags & flag != 0;
    rr::plan(
        r,
        &rr::Asked {
            context: std::ptr::from_ref(context) as usize,
            hdr: is(xess::FFX_HDR),
            objects: [asked.needed[1], asked.needed[2]],
            depth: &textures.needed[1],
            motion: &textures.needed[2],
            motion_scale: asked.motion_scale.map(one),
            motion_at_output: is(xess::FFX_DISPLAY_RESOLUTION_MV),
            motion_jittered: is(xess::FFX_MV_JITTERED),
            jitter: asked.jitter,
            render: asked.render,
            output: asked.output,
            planes: asked.planes,
            angle: asked.fov,
            inverted: is(xess::FFX_DEPTH_INVERTED),
            reset: asked.reset,
        },
    )
}

/// A factor, or one if it is none.
fn one(v: f32) -> f32 {
    if v.is_finite() && v != 0.0 { v } else { 1.0 }
}

/// All that Ray Reconstruction is told of the surfaces, by NVIDIA's names; those there are none of too, for it keeps what it was told last.
fn told(g: &rr::Guides) -> [(&'static CStr, *mut c_void); 13] {
    let raw = |r: Option<&ID3D12Resource>| r.map_or(null_mut(), Interface::as_raw);
    [
        (c"DLSS.Input.DiffuseAlbedo", raw(Some(&g.colours))),
        (c"DLSS.Input.SpecularAlbedo", raw(Some(&g.reflected))),
        // (With the roughness beside them.)
        (c"GBuffer.Normals", raw(Some(&g.normals))),
        (c"GBuffer.Roughness", raw(None)),
        // (Only if it has to work out the reflections' motion itself: DLSS-RR guide, 3.4.8 and 3.4.9.)
        (c"DLSSD.SpecularHitDistance", raw(g.hit.as_ref().filter(|_| g.specular_motion.is_none()))),
        (c"GBuffer.SpecularMvec", raw(g.specular_motion.as_ref())),
        (c"DLSSD.ResponsivityMask", raw(g.responsivity.as_ref())),
        (c"DLSSD.ScreenSpaceSubsurfaceScatteringGuide", raw(g.skin.as_ref())),
        (c"DLSS.Input.Bias.Current.Color.Mask", raw(None)),
        (c"TransparencyMask", raw(None)),
        (c"DLSS.DisocclusionMask", raw(None)),
        (c"GBuffer.Emissive", raw(None)),
        (c"DLSS.TransparencyLayer", raw(None)),
    ]
}

/// Records it into a list of ours, in which all textures are at home.
fn record(context: &Context, list: &ID3D12GraphicsCommandList7, asked: &Asked, textures: &Textures, milliseconds: f32) -> Result<(), String> {
    /// So long after it was given up no list of the card's has a feature any more.
    const LONG: Duration = Duration::from_secs(5);
    let mut state = state();
    let before = state.goes_on.take();
    state.old.retain(|(since, _)| since.elapsed() < LONG);
    match &textures.rays {
        Some(plan) => {
            let made = plan.as_ref().map_err(String::clone).and_then(|plan| {
                // (Its views are free once the card is through: `plan` is there until this list is written.)
                let guides = plan.record(list)?;
                run(&mut state, context, list, asked, textures, milliseconds, before, Some(&guides)).inspect_err(|_| rr::refused())?;
                rr::made(&guides);
                Ok(())
            });
            match made {
                Ok(()) => return Ok(()),
                Err(why) => rr::left(&why),
            }
        }
        // (Nobody wants it now: its memory is the card's again.)
        None => {
            let given_up = state.features[1].take();
            state.old.extend(given_up.map(|f| (Instant::now(), f)));
            state.refused[1] = None;
        }
    }
    run(&mut state, context, list, asked, textures, milliseconds, before, None)
}

/// Has one of the two make the picture: Ray Reconstruction if there are `guides`. `before`: which one made the last.
#[expect(clippy::too_many_arguments, reason = "all that belongs to one picture")]
fn run(
    state: &mut State,
    context: &Context,
    list: &ID3D12GraphicsCommandList7,
    asked: &Asked,
    textures: &Textures,
    milliseconds: f32,
    before: Option<usize>,
    guides: Option<&rr::Guides>,
) -> Result<(), String> {
    let ngx = NGX.get().ok_or("it is not there")?;
    let (rays, which) = (guides.is_some(), usize::from(guides.is_some()));
    let drawn = if rays { asked.render } else { [0, 1].map(|i| context.max_render[i].max(asked.render[i])) };
    let of = For { rays, drawn, output: asked.output, flags: feature_flags(context.flags) };
    if state.features[which].as_ref().is_none_or(|f| f.of != of) {
        if state.refused[which] == Some(of) {
            return Err("there is none for this size".into());
        }
        let given_up = state.features[which].take();
        state.old.extend(given_up.map(|f| (Instant::now(), f)));
        // (Not again, unless it works.)
        state.refused[which] = Some(of);
        state.features[which] = Some(make(ngx, list, of)?);
        state.refused[which] = None;
    }
    let anew = asked.reset || before != Some(which);
    let Some(Feature { handle, params, camera, .. }) = &mut state.features[which] else { return Err("it is not there".into()) };
    let map = Map { params: *params, layout: ngx.layout };
    let [color, depth, motion, out] = textures.needed.each_ref();
    // (Made in a texture of ours if it is sharpened from there into the engine's.)
    let device = &super::card::get().ok_or("there is no card")?.device;
    let between = sharpen::between(device, out, asked.output);
    let output = between.as_ref().unwrap_or(&out.resource);
    let [color, depth, motion] = [color, depth, motion].map(|t| t.resource.as_raw());
    let all = [(c"Color", color), (c"Output", output.as_raw()), (c"Depth", depth), (c"MotionVectors", motion)];
    all.into_iter().for_each(|(name, texture)| map.set_resource(name, texture));
    // (Ray Reconstruction takes none: DLSS-RR guide, 3.7.)
    map.set_resource(c"ExposureTexture", textures.besides[0].as_ref().filter(|_| !rays).map_or(null_mut(), |t| t.resource.as_raw()));
    map.set_f32(c"Jitter.Offset.X", asked.jitter[0]);
    map.set_f32(c"Jitter.Offset.Y", asked.jitter[1]);
    map.set_f32(c"MV.Scale.X", one(asked.motion_scale[0]));
    map.set_f32(c"MV.Scale.Y", one(asked.motion_scale[1]));
    map.set_i32(c"Reset", anew.into());
    map.set_f32(c"Sharpness", 0.0);
    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Width", asked.render[0]);
    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Height", asked.render[1]);
    map.set_f32(c"DLSS.Pre.Exposure", one(asked.pre_exposure));
    map.set_f32(c"DLSS.Exposure.Scale", 1.0);
    map.set_f32(c"FrameTimeDeltaInMsec", milliseconds);
    if let Some(guides) = guides {
        told(guides).into_iter().for_each(|(name, texture)| map.set_resource(name, texture));
        let there = guides.camera.map(|c| **camera = [c.world_to_view, c.view_to_clip]).is_some();
        for (name, matrix) in [(c"WorldToViewMatrix", &raw const camera[0]), (c"ViewToClipMatrix", &raw const camera[1])] {
            map.set_place(name, if there { matrix.cast() } else { null() });
        }
    }
    xess::written(list, output, true);
    // SAFETY: an open list, a feature that is kept until the card is through with it, and textures as DLSS wants them, which the list's recorder keeps.
    let result = unsafe { (ngx.evaluate)(list.as_raw(), *handle, *params, null()) };
    match &between {
        Some(from) if succeeded(result) => sharpen::record(device, list, from, out, asked.output, context.flags & xess::FFX_HDR != 0),
        _ => xess::written(list, output, false),
    }
    if !succeeded(result) {
        return Err(format!("a frame failed ({result:#x})"));
    }
    state.goes_on = Some(which);
    Ok(())
}

fn make(ngx: &Ngx, list: &ID3D12GraphicsCommandList7, of: For) -> Result<Feature, String> {
    let mut params = null_mut();
    // SAFETY: the core's function, and a place for the answer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !succeeded(result) || params.is_null() {
        return Err(format!("it has no parameters ({result:#x})"));
    }
    let (map, quality) = (Map { params, layout: ngx.layout }, quality(of.drawn[0], of.output[0]));
    let [larger, whole, rays] = ngx.models;
    for (name, value) in [
        (c"CreationNodeMask", 1),
        (c"VisibilityNodeMask", 1),
        (c"Width", of.drawn[0]),
        (c"Height", of.drawn[1]),
        (c"OutWidth", of.output[0]),
        (c"OutHeight", of.output[1]),
        (c"DLSS.Hint.Render.Preset.DLAA", whole),
        (c"DLSS.Hint.Render.Preset.UltraQuality", larger),
        (c"DLSS.Hint.Render.Preset.Quality", larger),
        (c"DLSS.Hint.Render.Preset.Balanced", larger),
        (c"DLSS.Hint.Render.Preset.Performance", larger),
        (c"DLSS.Hint.Render.Preset.UltraPerformance", larger),
    ] {
        map.set_u32(name, value);
    }
    if of.rays {
        for mode in [
            c"RayReconstruction.Hint.Render.Preset.DLAA",
            c"RayReconstruction.Hint.Render.Preset.UltraQuality",
            c"RayReconstruction.Hint.Render.Preset.Quality",
            c"RayReconstruction.Hint.Render.Preset.Balanced",
            c"RayReconstruction.Hint.Render.Preset.Performance",
            c"RayReconstruction.Hint.Render.Preset.UltraPerformance",
        ] {
            map.set_u32(mode, rays);
        }
        // The noise is to go; the roughness is in the direction's alpha; depth is as the card wrote it.
        map.set_i32(c"DLSS.Denoise.Mode", 1);
        map.set_u32(c"DLSS.Roughness.Mode", 1);
        map.set_u32(c"DLSS.Use.HW.Depth", 1);
    }
    map.set_i32(c"PerfQualityValue", quality);
    map.set_i32(c"DLSS.Feature.Create.Flags", of.flags);
    map.set_i32(c"DLSS.Enable.Output.Subrects", 0);
    map.set_i32(c"FreeMemOnReleaseFeature", 1);
    let mut handle = null_mut();
    // SAFETY: an open list, the core's parameters, and a place for the answer.
    let result = unsafe { (ngx.create)(list.as_raw(), if of.rays { RAY_RECONSTRUCTION } else { SUPER_SAMPLING }, params, &mut handle) };
    if !succeeded(result) || handle.is_null() {
        // SAFETY: made just now.
        unsafe { (ngx.destroy)(params) };
        return Err(format!("there is none for {of:?} ({result:#x})"));
    }
    let (name, model) = if of.rays { ("Ray Reconstruction", rays) } else { ("DLSS", if quality == 5 { whole } else { larger }) };
    tracing::info!("{name} begins: {of:?}, quality {quality}, model {model}");
    Ok(Feature { of, handle, params, camera: Box::default() })
}

#[cfg(test)]
pub(super) fn begin_for_tests(device: &ID3D12Device) {
    _ = begin(device, &folder()).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dlss_is_asked_for_what_the_engine_says() {
        // (The engine's 0x29: HDR, depth from far to near, exposure found by the upscaler.)
        assert_eq!(feature_flags(0x29), 0b1011);
        assert_eq!(feature_flags(xess::FFX_DISPLAY_RESOLUTION_MV | xess::FFX_MV_JITTERED), 0b0100);
        assert_eq!([3840, 2560, 2224, 1920, 1280].map(|drawn| quality(drawn, 3840)), [5, 2, 1, 0, 3]);
        assert_eq!([None, Some(" k "), Some("13"), Some("what"), Some("default")].map(|asked| preset(asked, b'M')), [13, 11, 13, 13, 0]);
    }

    /// On NVIDIA's cards, with its model in `LARP_DLSS_PATH`: a picture of one colour comes out in that colour, in the output's size.
    #[test]
    #[ignore = "wants a card of NVIDIA's and its model (LARP_DLSS_PATH)"]
    fn a_plain_picture_comes_out_plain_and_larger() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        super::super::card::make().unwrap();
        let card = super::super::card::get().unwrap();
        let gpu = super::super::testgpu::Gpu { device: card.device.clone(), queue: card.graphics.clone() };
        begin_for_tests(&gpu.device);
        let ngx = NGX.get().unwrap();
        let (drawn, output) = ([1920u32, 1080], [3840u32, 2160]);
        let texture = |[width, height]: [u32; 2], format, flags| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: width.into(),
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: flags,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            unsafe { gpu.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made) }.unwrap();
            made.unwrap()
        };
        let both = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let color = texture(drawn, DXGI_FORMAT_R16G16B16A16_FLOAT, both);
        let (depth, motion) = (texture(drawn, DXGI_FORMAT_R32_FLOAT, both), texture(drawn, DXGI_FORMAT_R16G16_FLOAT, both));
        let large = texture(output, DXGI_FORMAT_R16G16B16A16_FLOAT, both);
        let views: ID3D12DescriptorHeap =
            unsafe { gpu.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 3, ..Default::default() }) }.unwrap();
        let turn = |list: &ID3D12GraphicsCommandList7, of: &ID3D12Resource, from, to| unsafe { super::super::framegen::turn(list, of, from, to) };
        gpu.run(|list| unsafe {
            for (i, (of, value)) in [(&color, [0.5, 0.25, 0.125, 1.0]), (&depth, [0.25; 4]), (&motion, [0.0; 4])].into_iter().enumerate() {
                let step = gpu.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: views.GetCPUDescriptorHandleForHeapStart().ptr + i * step };
                gpu.device.CreateRenderTargetView(of, None, at);
                turn(list, of, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET);
                list.ClearRenderTargetView(at, &value, None);
                turn(list, of, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON);
            }
        });
        let mut feature = None;
        for n in 0..8 {
            gpu.run(|list| {
                let f = feature.get_or_insert_with(|| make(ngx, list, For { rays: false, drawn, output, flags: feature_flags(0x29) }).unwrap());
                let map = Map { params: f.params, layout: ngx.layout };
                for (name, of) in [(c"Color", &color), (c"Output", &large), (c"Depth", &depth), (c"MotionVectors", &motion)] {
                    map.set_resource(name, of.as_raw());
                }
                map.set_f32(c"Jitter.Offset.X", 0.0);
                map.set_f32(c"Jitter.Offset.Y", 0.0);
                map.set_f32(c"MV.Scale.X", 1.0);
                map.set_f32(c"MV.Scale.Y", 1.0);
                map.set_i32(c"Reset", i32::from(n == 0));
                map.set_u32(c"DLSS.Render.Subrect.Dimensions.Width", drawn[0]);
                map.set_u32(c"DLSS.Render.Subrect.Dimensions.Height", drawn[1]);
                map.set_f32(c"DLSS.Pre.Exposure", 1.0);
                map.set_f32(c"DLSS.Exposure.Scale", 1.0);
                xess::written(list, &large, true);
                let result = unsafe { (ngx.evaluate)(list.as_raw(), f.handle, f.params, null()) };
                xess::written(list, &large, false);
                assert!(succeeded(result), "{result:#x}");
            });
        }
        // The texel in the middle, as four halves.
        let row = (output[0] * 8).next_multiple_of(256);
        let bytes = super::super::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, u64::from(row) * u64::from(output[1]), D3D12_RESOURCE_FLAG_NONE);
        let place = |of: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION { pResource: unsafe { std::mem::transmute_copy(of) }, ..Default::default() };
        let mut into = place(&bytes);
        into.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        into.Anonymous.PlacedFootprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R16G16B16A16_FLOAT, Width: output[0], Height: output[1], Depth: 1, RowPitch: row },
        };
        gpu.run(|list| unsafe { list.CopyTextureRegion(&into, 0, 0, 0, &place(&large), None) });
        let got = gpu.read_buffer(&bytes, u64::from(row) * u64::from(output[1] / 2) + u64::from(output[0] / 2) * 8, 8);
        // (0.5, 0.25 and 0.125 as halves are 0x3800, 0x3400 and 0x3000: a little off in the last bits.)
        for (i, want) in [0x3800i32, 0x3400, 0x3000].into_iter().enumerate() {
            let is = i32::from(u16::from_le_bytes([got[2 * i], got[2 * i + 1]]));
            assert!((is - want).abs() < 64, "{got:x?}");
        }
    }
}

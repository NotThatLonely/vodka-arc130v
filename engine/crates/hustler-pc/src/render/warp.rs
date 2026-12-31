//! NVIDIA's Frame Warp (`docs/PC_RENDER.md`, "Frame Warp"): right before a picture is shown it is turned to where the camera looks by then.
//!
//! A picture is made from what the mouse and the right stick said when its frame began, and is shown some milliseconds later. What they said since is
//! known ([`hustler_input::aim`]), and how far that turns the camera is foretold from it ([`foretell`]). The library `nvngx_latewarp.dll` (a player's own
//! copy, in a folder DLSS's is looked for in) takes the picture, its depth and both cameras, and turns it. A turn brings a strip into view that was not
//! drawn: it shows the picture's edge mirrored, which `shaders/warp_edges.hlsl` lays around it before.
//!
//! The interface is no part of the picture and stays where it is, except where the engine draws it into the picture (3840x2160).
//!
//! A frame's depth and camera come from [`super::xefg`], as those for generated pictures do. With DLSS making those, the engine's picture is turned before
//! they are made, about the eye alone, and DLSS is told of the turn by a field of where everything went. With XeSS making them there is no turn. From
//! Darner's `render/warp.rs` (GPL-3.0-or-later).
use std::any::Any;
use std::ffi::{CString, c_void};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::dlss::{self, Map, Params, succeeded};
use super::framegen::View;
use super::passes::{self, Is, Pass};
use super::xefg::Input;

mod foretell;

pub(crate) use foretell::ConsumedInput;
use foretell::{CameraTuning, now_ns, orbit_view, pose};

/// NGX's number for it.
const FEATURE: i32 = 15;
const LIBRARY: &str = "nvngx_latewarp.dll";
/// The library's version whose names for things are known.
const KNOWN: u16 = 310;
/// As far as it turns a picture if nothing is said, in degrees. From 2 on the library works another way, which leaves holes.
const USUAL_REACH: f32 = 1.9;

// ---- What is wanted -----------------------------------------------------------------------------------------------------------------------

static ASKED: AtomicBool = AtomicBool::new(false);
static REACH: AtomicU32 = AtomicU32::new(USUAL_REACH.to_bits());
/// It failed: not until the next start.
static GAVE_UP: AtomicBool = AtomicBool::new(false);

/// The player wants it, or not any more. Any thread, any time.
pub(crate) fn ask(on: bool) {
    if on {
        listen();
    }
    if ASKED.swap(on, Relaxed) != on {
        AGAIN.fetch_add(1, Relaxed);
        note(Now::Ready);
        tracing::info!("Frame Warp: {}", if on { "asked for" } else { "off" });
    }
}

/// How far it may turn a picture, in degrees; none: as usual.
pub(crate) fn ask_reach(degrees: Option<f64>) {
    let reach = degrees.map_or(USUAL_REACH, |d| d as f32).clamp(0.5, 15.0);
    if REACH.swap(reach.to_bits(), Relaxed) != reach.to_bits() {
        tracing::info!("Frame Warp: at most {reach}° from here on");
    }
}

/// What the environment says beyond the settings (`LARP_FRAME_WARP_...`), once.
struct Tuning {
    camera: CameraTuning,
    /// With generated pictures too (`WITH_FG`), told of the turn (`FG_FIELD`).
    generated: bool,
    field: bool,
    /// How much of the picture is mirrored on each side (`EDGE_PAD`).
    edge: u32,
    /// So late does what was read count (`INPUT_DELAY_MS`), to see what it does.
    late_ns: u64,
    /// Every turn is in the log (`TRACE`).
    trace: bool,
}

fn yes(value: Option<&str>, usual: bool) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => true,
        _ => usual,
    }
}

/// 96 pixels unless a number is given, in steps of a group of the program's.
fn edge(value: Option<&str>) -> u32 {
    value.and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(96).min(256) / 8 * 8
}

fn tuning() -> &'static Tuning {
    static TUNING: OnceLock<Tuning> = OnceLock::new();
    TUNING.get_or_init(|| {
        let said = |name: &str| std::env::var(format!("LARP_FRAME_WARP_{name}")).ok();
        let late = said("INPUT_DELAY_MS").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0);
        Tuning {
            camera: CameraTuning::parse(said("ORBIT").as_deref(), said("PITCH").as_deref()),
            generated: yes(said("WITH_FG").as_deref(), true),
            field: yes(said("FG_FIELD").as_deref(), true),
            edge: edge(said("EDGE_PAD").as_deref()),
            late_ns: (late.clamp(0.0, 50.0) * 1e6) as u64,
            trace: yes(said("TRACE").as_deref(), false),
        }
    })
}

fn camera_tuning() -> &'static CameraTuning {
    &tuning().camera
}

/// A file's version, from what Windows keeps of it in the file.
fn version(file: &[u8]) -> Option<[u16; 4]> {
    let start = [0xfeef_04bd_u32.to_le_bytes(), 0x0001_0000_u32.to_le_bytes()].concat();
    let at = file.windows(start.len()).position(|w| w == start)?;
    let word = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?));
    let (most, least) = (word(at + 8)?, word(at + 12)?);
    Some([(most >> 16) as u16, most as u16, (least >> 16) as u16, least as u16])
}

fn known(version: Option<[u16; 4]>) -> Result<(), String> {
    match version {
        Some([KNOWN, ..]) => Ok(()),
        Some(v) => Err(format!("{LIBRARY} is version {}.{}.{}.{}, and only {KNOWN} is known", v[0], v[1], v[2], v[3])),
        None => Err(format!("{LIBRARY} has no version")),
    }
}

/// Why the library cannot be used, if it cannot. Looked at once, when DLSS is ready.
fn library() -> Result<(), String> {
    static FOUND: OnceLock<Result<(), String>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let file = dlss::folder().join(LIBRARY);
            let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            known(version(&bytes))?;
            tracing::info!("Frame Warp: {} is version {:?}", file.display(), version(&bytes).unwrap_or_default());
            Ok(())
        })
        .clone()
}

/// Whether this card has it: one that DLSS runs on.
pub(crate) fn offered() -> bool {
    dlss::there()
}

/// Whether frames are to be gathered for it.
pub(super) fn wanted() -> bool {
    ASKED.load(Relaxed) && !GAVE_UP.load(Relaxed) && offered() && library().is_ok()
}

// ---- How it stands -----------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Now {
    /// The last picture had nothing to be turned for.
    Ready,
    Turns,
    /// Another generator than DLSS makes pictures, the environment keeps it from those, or the interface is in the picture.
    Aside,
    /// By how much the mouse turns the camera is not known yet.
    Learns,
    /// Nothing says how the picture was seen.
    NoFrame,
}

static NOW: AtomicU8 = AtomicU8::new(Now::Ready as u8);
static AGE: AtomicU32 = AtomicU32::new(0);
static DEGREES: AtomicU32 = AtomicU32::new(0);
static TURNED: AtomicU64 = AtomicU64::new(0);

fn note(now: Now) {
    NOW.store(now as u8, Relaxed);
}

/// How it stands, for a menu; nothing while it is off.
pub(crate) fn status() -> String {
    if !ASKED.load(Relaxed) {
        return String::new();
    }
    if !offered() {
        return "It needs an RTX card and a driver with DLSS.".into();
    }
    if let Err(why) = library() {
        return format!("Off: {why}.");
    }
    if GAVE_UP.load(Relaxed) {
        return "Off until the next start: the library failed (the log says how).".into();
    }
    const WORDS: [&str; 5] = [
        "On: nothing to turn right now.",
        "",
        "Stands aside: this frame generation cannot be told of it, or the interface is in the picture (at 3840x2160 until the next start).",
        "Learns how far the mouse turns the camera.",
        "Waits for a frame of the game's world.",
    ];
    let now = NOW.load(Relaxed);
    if now == Now::Turns as u8 {
        return format!("On: the last picture was turned by {:.2}°, for {:.1} ms.", f32::from_bits(DEGREES.load(Relaxed)), f32::from_bits(AGE.load(Relaxed)));
    }
    WORDS.get(usize::from(now)).copied().unwrap_or_default().into()
}

/// For the log's figures.
pub(super) fn line() -> Option<String> {
    ASKED.load(Relaxed).then(|| format!("Frame Warp: {} pictures turned. {}", TURNED.load(Relaxed), status()))
}

// ---- What the mouse and the stick say ----------------------------------------------------------------------------------------------------

/// Grows when what was learned of the camera's movement says nothing of the next: the view is locked or free again, counts were lost.
static AGAIN: AtomicU64 = AtomicU64::new(1);
static LOCKED: AtomicBool = AtomicBool::new(false);
static DRIVES: AtomicBool = AtomicBool::new(false);

fn listen() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| hustler_input::aim::tell(hustler_input::aim::Told { counts, taken, dropped, stick }));
}

/// The player does not look through the camera now (a wheel, a menu, a film).
fn locked() -> bool {
    let locked = !hustler_input::aim::looks();
    if LOCKED.swap(locked, Relaxed) != locked {
        AGAIN.fetch_add(1, Relaxed);
    }
    locked
}

fn counts(right: i32, down: i32) {
    if ASKED.load(Relaxed) && (right, down) != (0, 0) && !LOCKED.load(Relaxed) {
        let mut pose = pose();
        let (x, y) = pose.live_mouse;
        pose.push_mouse(now_ns(), x + i64::from(right), y + i64::from(down));
    }
}

fn taken(scale: [f32; 2]) {
    if ASKED.load(Relaxed) {
        let mut pose = pose();
        pose.consumed.scale = scale.map(f64::from);
        pose.consume_mouse(now_ns());
    }
}

fn dropped() {
    if ASKED.load(Relaxed) {
        let mut pose = pose();
        if pose.live_mouse != (pose.consumed.mouse_x, pose.consumed.mouse_y) {
            pose.consume_mouse(now_ns());
            AGAIN.fetch_add(1, Relaxed);
        }
    }
}

fn stick(right: f32, up: f32, drives: bool) {
    if !ASKED.load(Relaxed) {
        return;
    }
    DRIVES.store(drives, Relaxed);
    if !locked() {
        let now = now_ns();
        pose().read_stick(now, right, up);
    }
}

/// What the game had taken of both when its camera was read (`view`; none: that is not known, or the picture has nothing before it).
pub(super) fn seen(view: Option<View>) -> ConsumedInput {
    if !ASKED.load(Relaxed) {
        return ConsumedInput::default();
    }
    let mut pose = pose();
    let consumed = ConsumedInput {
        generation: AGAIN.load(Relaxed),
        first: crate::engine::first_person::on(),
        vehicle: DRIVES.load(Relaxed),
        frame_ns: now_ns(),
        ..pose.consumed
    };
    pose.latest = view.map(|view| (view, consumed));
    consumed
}

/// Where the camera of a frame looks by now; none: hardly anywhere else. `about_the_eye`: it does not move.
fn foretold(view: &View, taken: ConsumedInput, reset: bool, about_the_eye: bool) -> Option<View> {
    let t = tuning();
    let fresh = reset
        || locked()
        || taken.generation != AGAIN.load(Relaxed)
        || taken.first != crate::engine::first_person::on()
        || taken.vehicle != DRIVES.load(Relaxed);
    let said = pose().predict(view, taken, now_ns(), t.late_ns, fresh, f32::from_bits(REACH.load(Relaxed)).into());
    note(if said.calibrating { Now::Learns } else { Now::Ready });
    let [right, up] = said.turn;
    let degrees = right.hypot(up).to_degrees();
    AGE.store((said.age_ms as f32).to_bits(), Relaxed);
    DEGREES.store((degrees as f32).to_bits(), Relaxed);
    if t.trace {
        tracing::info!("Frame Warp: {said:?} (the camera went {:?}, {:?} off), {taken:?}", said.observed, said.error);
    }
    let radius = if about_the_eye { 0.0 } else { said.radius };
    (degrees >= 0.02).then(|| orbit_view(view, right, up, radius))
}

// ---- The library's part -------------------------------------------------------------------------------------------------------------------

/// Goes when the last list that used it has run.
struct Feature {
    handle: usize,
    params: usize,
}

impl Drop for Feature {
    fn drop(&mut self) {
        let Ok(ngx) = dlss::core() else { return };
        let _one = dlss::state();
        // SAFETY: made by the library for us; no list uses it any more.
        unsafe {
            (ngx.release)(self.handle as *mut c_void);
            (ngx.destroy)(self.params as *mut Params);
        }
    }
}

impl Feature {
    /// `list` is open.
    fn new(list: &ID3D12GraphicsCommandList7, size: [u32; 2]) -> Result<Feature, String> {
        let ngx = dlss::core()?;
        let _one = dlss::state();
        let mut params = std::ptr::null_mut();
        // SAFETY: a place for the answer.
        let said = unsafe { (ngx.allocate)(&mut params) };
        if !succeeded(said) || params.is_null() {
            return Err(format!("no parameters ({said:#x})"));
        }
        let map = Map { params, layout: ngx.layout };
        for (name, value) in [(c"CreationNodeMask", 1), (c"VisibilityNodeMask", 1), (c"Latewarp.Output.Width", size[0]), (c"Latewarp.Output.Height", size[1])] {
            map.set_u32(name, value);
        }
        let mut handle = std::ptr::null_mut();
        // SAFETY: an open list of ours, the parameters just filled, a place for the answer.
        let said = unsafe { (ngx.create)(list.as_raw(), FEATURE, params, &mut handle) };
        if !succeeded(said) || handle.is_null() {
            // SAFETY: made just now.
            unsafe { (ngx.destroy)(params) };
            return Err(format!("it is refused for {size:?} ({said:#x})"));
        }
        Ok(Feature { handle: handle as usize, params: params as usize })
    }
}

/// How a picture and its depth lie in the larger ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    size: [u32; 2],
    depth: [u32; 2],
    edge: u32,
    depth_edge: [u32; 2],
    format: DXGI_FORMAT,
}

impl Layout {
    fn new(size: [u32; 2], format: DXGI_FORMAT, depth: [u32; 2], edge: u32) -> Option<Layout> {
        const MOST: u32 = D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION;
        let mut depth_edge = [0; 2];
        for i in 0..2 {
            if size[i] < edge.max(1) || size[i] > MOST - 2 * edge || !(1..=MOST).contains(&depth[i]) {
                return None;
            }
            // (Each side by itself, to the nearest of the depth's.)
            depth_edge[i] = (edge * depth[i] + size[i] / 2) / size[i];
            if depth[i] + 2 * depth_edge[i] > MOST {
                return None;
            }
        }
        Some(Layout { size, depth, edge, depth_edge, format })
    }

    fn whole(&self) -> [u32; 2] {
        self.size.map(|n| n + 2 * self.edge)
    }

    fn whole_depth(&self) -> [u32; 2] {
        [0, 1].map(|i| self.depth[i] + 2 * self.depth_edge[i])
    }

    /// The camera that sees all of the larger one.
    fn camera(&self, view: &View) -> View {
        let mut wide = *view;
        for i in 0..2 {
            let part = f64::from(self.size[i]) / f64::from(self.whole()[i]);
            for j in 0..4 {
                wide.to_clip[j][i] *= part;
                wide.from_clip[i][j] /= part;
            }
        }
        wide
    }
}

/// Ours for pictures of one layout, at home between lists.
struct Made {
    layout: Layout,
    colour: ID3D12Resource,
    depth: ID3D12Resource,
    output: ID3D12Resource,
    feature: Feature,
}

/// The field for generated pictures, half as large as the picture on each side, at home.
#[derive(Clone)]
pub(super) struct Field {
    pub(super) texture: ID3D12Resource,
    pub(super) size: [u32; 2],
}

const EDGES: &[u8] = include_bytes!("../../shaders/warp_edges.dxil");
const FIELD: &[u8] = include_bytes!("../../shaders/warp_field.dxil");
const FIELD_WORDS: usize = 35;

/// A matrix as the library and our program read it: row by row.
fn floats(m: &[[f64; 4]; 4]) -> [f32; 16] {
    std::array::from_fn(|i| m[i / 4][i % 4] as f32)
}

/// What the field's program is told; none: it cannot say this turn at every place of the picture.
fn field_words(drawn: &View, turned: &View, size: [u32; 2]) -> Option<[u32; FIELD_WORDS]> {
    let to = |from: &View, to: &View| -> Option<[f32; 16]> {
        let m = floats(&from.clip_to_clip_of(to));
        // (Both numbers are largest at a corner, as long as nothing there is behind the camera.)
        let fits = |x: f32, y: f32| {
            let of = |i: usize| x * m[i] + y * m[i + 4] + m[i + 12];
            of(3) > 1e-6 && [0, 1].iter().all(|&i| (of(i) / of(3)).abs() <= 65504.0)
        };
        (m.iter().all(|v| v.is_finite()) && fits(-1.0, -1.0) && fits(1.0, -1.0) && fits(-1.0, 1.0) && fits(1.0, 1.0)).then_some(m)
    };
    if drawn.to_world[3] != turned.to_world[3] || drawn.to_clip != turned.to_clip {
        return None;
    }
    let mut words = [0; FIELD_WORDS];
    let matrices = [to(turned, drawn)?, to(drawn, turned)?];
    words.iter_mut().zip(matrices.iter().flatten()).for_each(|(w, v)| *w = v.to_bits());
    words[32..].copy_from_slice(&[size[0], size[1], u32::from(drawn.to_world == turned.to_world)]);
    Some(words)
}

/// A picture of the engine's: its texture, at home, its size, and the format it is seen in.
#[derive(Clone, Copy)]
pub(super) struct Picture<'a> {
    pub(super) texture: &'a ID3D12Resource,
    pub(super) size: [u32; 2],
    pub(super) format: DXGI_FORMAT,
}

/// What a list needs until it has run.
pub(super) type Keeps = Vec<Box<dyn Any + Send>>;

/// Textures go from one use to another.
fn turn(list: &ID3D12GraphicsCommandList7, textures: &[&ID3D12Resource], from: Is, to: Is) {
    textures.iter().for_each(|texture| passes::turn(list, texture, from, to));
}

/// The camera of a frame.
fn camera(input: &Input) -> Option<View> {
    View::of(input.camera.as_ref()?, input.planes, input.fov)
}

/// So many fields go round between Frame Warp and Streamline.
const GIVEN: usize = 3;

/// The present's.
#[derive(Default)]
pub(super) struct Warp {
    edges: Option<Pass>,
    fields: Option<Pass>,
    made: Option<Arc<Made>>,
    field: Option<Field>,
    /// The fields of the last presents, which Streamline reads in its own time.
    given: std::collections::VecDeque<Field>,
    /// The picture that is shown instead of the engine's.
    shown: Option<(ID3D12Resource, [u32; 2], DXGI_FORMAT)>,
    /// With mirrored edges it failed; it goes on without.
    plain: bool,
    frames: u32,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Made {}

impl Warp {
    /// Somebody else makes pictures between the engine's, who is not told of a turned one, or the interface is in the picture.
    pub(super) fn aside(&mut self) {
        (self.made, self.shown) = (None, None);
        if wanted() {
            note(Now::Aside);
        }
    }

    /// The picture the engine shows, turned: another one that is shown in its place, at home. None: it is shown as it is. `keeps` stays until the list has
    /// run.
    pub(super) fn shows(&mut self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, picture: Picture, input: Option<&Input>, keeps: &mut Keeps) -> Option<ID3D12Resource> {
        if !wanted() {
            (self.made, self.shown) = (None, None);
            return None;
        }
        let Some((input, view)) = input.and_then(|i| camera(i).map(|view| (i, view))) else {
            pose().missed_present();
            note(Now::NoFrame);
            return None;
        };
        let to = foretold(&view, input.consumed, input.reset, false)?;
        let texture = self.another(device, picture, keeps)?;
        self.turned(device, list, picture, input, &view, &to, &texture, keeps).then_some(texture)
    }

    /// Ours that is shown in `picture`'s place.
    fn another(&mut self, device: &ID3D12Device, picture: Picture, keeps: &mut Keeps) -> Option<ID3D12Resource> {
        let shown = match self.shown.take().filter(|s| (s.1, s.2) == (picture.size, picture.format)) {
            Some(shown) => shown,
            None => match passes::texture(device, picture.size, picture.format) {
                Ok(texture) => (texture, picture.size, picture.format),
                Err(why) => {
                    give_up(&why);
                    return None;
                }
            },
        };
        let texture = shown.0.clone();
        keeps.push(Box::new(texture.clone()));
        self.shown = Some(shown);
        Some(texture)
    }

    /// The same for a picture Streamline makes others of, about the eye: with what Streamline has to be told of the turn.
    pub(super) fn before_streamline(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        picture: Picture,
        input: Option<&Input>,
        keeps: &mut Keeps,
    ) -> Option<(ID3D12Resource, Field)> {
        if !wanted() || !tuning().generated || !tuning().field {
            self.aside();
            return None;
        }
        let Some((input, view)) = input.and_then(|i| camera(i).map(|view| (i, view))) else {
            pose().missed_present();
            note(Now::NoFrame);
            return None;
        };
        let to = foretold(&view, input.consumed, input.reset, true)?;
        let texture = self.another(device, picture, keeps)?;
        // (Not into one that Streamline may still read.)
        self.field = if self.given.len() >= GIVEN { self.given.pop_front() } else { None };
        let field = match self.said(device, list, picture.size, &view, &to) {
            Ok(field) => field,
            Err(why) => {
                give_up(&why);
                return None;
            }
        };
        keeps.push(Box::new(field.clone()));
        self.given.push_back(field.clone());
        self.turned(device, list, picture, input, &view, &to, &texture, keeps).then_some((texture, field))
    }

    /// Records the field of a turn.
    fn said(&mut self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, size: [u32; 2], drawn: &View, turned: &View) -> Result<Field, String> {
        const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
        let half = size.map(|n| n.div_ceil(2));
        let words = field_words(drawn, turned, half).ok_or("the turn cannot be said")?;
        if self.fields.is_none() {
            // (It reads nothing; a table has at least one.)
            self.fields = Some(Pass::new(device, FIELD, FIELD_WORDS as u32, 1, 1)?);
        }
        if self.field.as_ref().is_none_or(|f| f.size != half) {
            self.field = Some(Field { texture: passes::texture(device, half, FORMAT)?, size: half });
        }
        let (Some(pass), Some(field)) = (&mut self.fields, &self.field) else { return Err("no field".into()) };
        turn(list, &[&field.texture], Is::Home, Is::Written);
        pass.run(device, list, &words, &[None], &[(&field.texture, FORMAT)], half.map(|n| n.div_ceil(8)));
        turn(list, &[&field.texture], Is::Written, Is::Home);
        Ok(field.clone())
    }

    /// Records the turn of `picture` from `drawn` to `to`, into `into`, which has its size and format and is at home. Whether it did.
    #[allow(clippy::too_many_arguments)]
    fn turned(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        picture: Picture,
        input: &Input,
        drawn: &View,
        to: &View,
        into: &ID3D12Resource,
        keeps: &mut Keeps,
    ) -> bool {
        let edge = if self.plain { 0 } else { tuning().edge };
        match self.recorded(device, list, picture, edge, input, drawn, to, into, keeps) {
            Ok(()) => {
                note(Now::Turns);
                if TURNED.fetch_add(1, Relaxed) == 0 {
                    tracing::info!("Frame Warp: turns the pictures now: the first by {:.2}°, {:?} with {edge} pixels mirrored beside it", f32::from_bits(DEGREES.load(Relaxed)), picture.size);
                }
                true
            }
            Err(why) if edge > 0 => {
                tracing::warn!("Frame Warp: without mirrored edges from here on: {why}");
                self.plain = true;
                self.made = None;
                false
            }
            Err(why) => {
                give_up(&why);
                self.made = None;
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn recorded(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        picture: Picture,
        edge: u32,
        input: &Input,
        drawn: &View,
        to: &View,
        into: &ID3D12Resource,
        keeps: &mut Keeps,
    ) -> Result<(), String> {
        let from = &input.depth;
        // SAFETY: a plain question.
        let desc = unsafe { from.GetDesc() };
        let layout = Layout::new(picture.size, picture.format, input.size, edge).ok_or("its size does not fit")?;
        if u64::from(layout.depth[0]) > desc.Width || layout.depth[1] > desc.Height {
            return Err("the depth is smaller than what was drawn".into());
        }
        if self.edges.is_none() {
            self.edges = Some(Pass::new(device, EDGES, 8, 2, 2)?);
        }
        if self.made.as_ref().is_none_or(|m| m.layout != layout) {
            let (whole, depth) = (layout.whole(), layout.whole_depth());
            self.made = Some(Arc::new(Made {
                layout,
                colour: passes::texture(device, whole, layout.format)?,
                depth: passes::texture(device, depth, DXGI_FORMAT_R32_FLOAT)?,
                output: passes::texture(device, whole, layout.format)?,
                feature: Feature::new(list, whole)?,
            }));
            tracing::info!("Frame Warp: the library's part is made for {layout:?}");
        }
        let (Some(pass), Some(made)) = (&mut self.edges, &self.made) else { return Err("nothing is made".into()) };
        keeps.push(Box::new((made.clone(), from.clone())));
        let ours = [&made.colour, &made.depth];
        let engines = [picture.texture, from];
        let ([w, h], [dw, dh], [dx, dy]) = (layout.size, layout.depth, layout.depth_edge);
        let groups = [0, 1].map(|i| layout.whole()[i].max(layout.whole_depth()[i]).div_ceil(8));
        self.frames = self.frames.wrapping_add(1);
        turn(list, &engines, Is::Home, Is::Read);
        turn(list, &ours, Is::Home, Is::Written);
        pass.run(
            device,
            list,
            &[w, h, dw, dh, edge, edge, dx, dy],
            &[Some((picture.texture, picture.format)), Some((from, passes::plain(desc.Format)))],
            &[(&made.colour, layout.format), (&made.depth, DXGI_FORMAT_R32_FLOAT)],
            groups,
        );
        turn(list, &engines, Is::Read, Is::Home);
        turn(list, &ours, Is::Written, Is::Read);
        turn(list, &[&made.output], Is::Home, Is::Written);
        let said = made.evaluate(list, &layout.camera(drawn), &layout.camera(to), self.frames);
        // SAFETY: as above. The part of the output that is copied lies in it, and is as large as `into`.
        unsafe {
            turn(list, &[&made.output], Is::Written, Is::Home);
            turn(list, &ours, Is::Read, Is::Home);
            if !succeeded(said) {
                return Err(format!("the library refuses a picture ({said:#x})"));
            }
            let place = |r: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(r),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: edge, top: edge, front: 0, right: edge + w, bottom: edge + h, back: 1 };
            turn(list, &[into], Is::Home, Is::CopiedInto);
            list.CopyTextureRegion(&place(into), 0, 0, 0, &place(&made.output), Some(&part));
            turn(list, &[into], Is::CopiedInto, Is::Home);
        }
        Ok(())
    }
}

impl Made {
    /// Records the library's turn; its answer.
    fn evaluate(&self, list: &ID3D12GraphicsCommandList7, drawn: &View, to: &View, frame: u32) -> u32 {
        const NOT_THERE: u32 = 0xbad0_0000;
        let Ok(ngx) = dlss::core() else { return NOT_THERE };
        let map = Map { params: self.feature.params as *mut Params, layout: ngx.layout };
        let _one = dlss::state();
        for (name, texture) in [(c"Latewarp.HudlessColor", &self.colour), (c"Depth", &self.depth), (c"Output", &self.output)] {
            map.set_resource(name, texture.as_raw());
        }
        for name in [c"Latewarp.Backbuffer", c"Latewarp.UIColorAlpha", c"MotionVectors", c"Latewarp.NoWarpMask", c"Latewarp.MatrixBuffer"] {
            map.set_resource(name, std::ptr::null_mut());
        }
        let matrices = [&to.from_world, &to.to_clip, &drawn.from_world, &drawn.to_clip].map(floats);
        let names = [c"Latewarp.WorldToViewMatrix", c"Latewarp.ViewToClipMatrix", c"Latewarp.PrevRenderedWorldToViewMatrix", c"Latewarp.PrevRenderedViewToClipMatrix"];
        names.iter().zip(&matrices).for_each(|(name, matrix)| map.set_place(name, matrix.as_ptr().cast()));
        let (whole, depth) = (self.layout.whole(), self.layout.whole_depth());
        for (name, [w, h]) in [("Latewarp.HudlessColor", whole), ("Latewarp.Output", whole), ("Latewarp.Depth", depth)] {
            for (part, value) in [("Base.X", 0), ("Base.Y", 0), ("Width", w), ("Height", h)] {
                let name = CString::new(format!("{name}.Subrect.{part}")).expect("a text without an end in it");
                map.set_u32(&name, value);
            }
        }
        // (The engine's is 1 at the near plane.)
        map.set_i32(c"Latewarp.DepthInverted", 1);
        map.set_i32(c"Latewarp.IsRenderedFrame", 0);
        for (name, value) in [(c"Latewarp.EvalFlags", 0), (c"Latewarp.UsePremultiplyUIAlpha", 0), (c"Latewarp.FrameID", frame)] {
            map.set_u32(name, value);
        }
        // SAFETY: an open list of ours; the feature and the textures are kept until it has run, and the matrices live until the call returns.
        unsafe { (ngx.evaluate)(list.as_raw(), self.feature.handle as *const c_void, map.params, std::ptr::null()) }
    }
}

fn give_up(why: &str) {
    if !GAVE_UP.swap(true, Relaxed) {
        tracing::warn!("Frame Warp: off until the next start: {why}");
    }
}

#[cfg(test)]
#[path = "warp_tests.rs"]
mod tests;

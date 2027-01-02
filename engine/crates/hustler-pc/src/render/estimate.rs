//! Light in the place of what rays would find, while ray tracing is off.
//!
//! The engine asks rays for the light that comes from walls and floors, for what is reflected where the screen does not show it, and for the light in
//! the air of a room. Without structures they find nothing, and its programs leave the sky's light everywhere or none: rooms are dark, and floors
//! glare. Right after such a program a pass of ours puts an estimate there: the light the surfaces on the screen sent out in the frame before, in
//! 64x36 cells, gathered at 160x90 points by how much of what is around each they cover.
//!
//! What was seen in every direction of the world is remembered besides (`remember` in the shader). The rays of the engine's probes find in it what
//! is where they go (`answer`), and with these answered the engine makes the light of surfaces itself: then nothing is put over it. For that the
//! camera is taken from the constants of the engine's programs.
//!
//! All of this, and where the programs have what is needed, is from Darner's `estimate.rs` (by TrustNo1, git.gtahub.st/TrustNo1/Darner,
//! GPL-3.0-or-later; the probes: its 2ecab05), with its defaults in the place of its choices. That a stand-in can be put there is a find of one of its contributors.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64};

use super::*;
use crate::render::desc::Pipeline;
use crate::render::decode::pc_format;
use crate::render::ray_parts;
use crate::render::rays::own_buffer;

/// What a program of the engine's does that something of ours follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Has the light of surfaces that comes from others ready.
    Resolves,
    /// The same, by programs that have all they write one entry further on.
    ResolvesFurther,
    /// Keeps the light the visible surfaces send out.
    Keeps,
    /// Adds the lamps' light to what the air scatters.
    Air,
    /// The same for what one sees through, and particles.
    Transparent,
    /// Gives rays of reflections that found nothing the sky's light.
    Misses,
    /// Gives rays of its probes that found nothing the sky's light.
    Probes,
    /// Measures light at places of the engine's choosing.
    Measures,
    /// Makes the mask of a mirror's view from its colours.
    MirrorColours,
    /// Draws the sky into a mirror's view, when all else in it is lit.
    MirrorSky,
    /// Adds what the frames before had of the layer one sees through: without rays glasses glow indoors with it.
    Glass,
}

/// By the sums of their programs ([`crate::render::created::hash`]).
pub(super) const ROLES: [(u64, Role); 16] = [
    (0x2fc5_d11e_ce80_c884, Role::Resolves),
    (0x34fb_51b8_a031_2e82, Role::Resolves),
    (0x5053_352a_c437_0ca1, Role::Resolves),
    (0x2bed_88a0_3a2f_5558, Role::Resolves),
    (0xcf76_6305_7382_2d04, Role::ResolvesFurther),
    (0x3b4f_6eb5_edb7_9848, Role::ResolvesFurther),
    (0xe6d8_226a_6870_f577, Role::Keeps),
    (0xb7de_1a80_5fbb_ac3c, Role::Air),
    (0x0b92_2bb7_5dab_88ed, Role::Transparent),
    (0x06bb_6e72_8c7c_99bf, Role::Misses),
    (0xb48d_48f8_304e_5bd3, Role::Probes),
    (0xb957_ea3d_2463_8c72, Role::Measures),
    (0x12ac_f5ee_639f_2bd7, Role::MirrorColours),
    (0x61e9_8125_98bd_0254, Role::MirrorColours),
    (0xb40b_64d9_7932_f31d, Role::MirrorSky),
    (0x3499_2f2b_65a7_89a5, Role::Glass),
];

impl Role {
    /// The part of the engine's rays it is about.
    fn part(self) -> ray_parts::Part {
        match self {
            Role::Misses | Role::MirrorColours | Role::MirrorSky | Role::Glass => ray_parts::Part::Reflections,
            _ => ray_parts::Part::Lighting,
        }
    }
}

pub(crate) fn role_of(of: &Pipeline) -> Option<Role> {
    [of.compute, of.pixel, of.mesh, of.vertex].into_iter().flatten().find_map(|hash| ROLES.iter().find(|r| r.0 == hash)).map(|r| r.1)
}

/// The engine's root parameter and the entry of its table where a program has a view.
type Place = (u8, u32);
/// What the program writes that a pass of ours goes over.
fn written(role: Role) -> Place {
    (1, match role {
        Role::Resolves => 22,
        Role::ResolvesFurther => 23,
        Role::Keeps => 2,
        Role::Air => 4,
        Role::Transparent | Role::Measures => 3,
        _ => 13,
    })
}
/// Of the program of [`Role::Misses`] the first root constant says what its rays are from: 0 and 1 are surfaces, one can see through or not; from 2
/// on it is water, which keeps its sky.
const WATER: u32 = 2;
/// What the card's clock knows our passes by ([`Recorder::mark`]).
const MARK: u64 = 0xe571_0000;
/// The bytes of one place's light, and by how much more than the light around it is lit: with less a phone's screen is dark.
const MEASURED: u64 = 56;
const MEASURED_TIMES: f32 = 3.0;
/// The camera's constants, for some programs of [`Role::Resolves`] and for the others, and for that of [`Role::Probes`].
const CAMERA: [Place; 2] = [(1, 27), (1, 28)];
const CAMERA_OF_PROBES: [Place; 1] = [(1, 16)];
/// For the program of [`Role::Probes`]: the constants that say, with the first root constant, which list of rays it goes through, and their word
/// there; which list that is, how many rays each has, where each begins, the lists, the rays, the probes; and the light of the rays.
const LISTS_OF_PROBES: (Place, u64) = ((1, 17), 76);
const READ_OF_PROBES: [Place; 6] = [(1, 8), (1, 6), (1, 10), (1, 11), (0, 7), (1, 12)];
const LIGHT_OF_RAYS: Place = (1, 14);

/// The share of the estimate: with all of it the light of a surface that lights itself on the screen grows from frame to frame.
const SHARE: f32 = 0.8;
/// The most the air scatters, as a multiple of the light around.
const AIR: f32 = 1.0;

/// Ours, in the order of [`CODE`].
#[derive(Clone, Copy, Debug)]
enum Part {
    Keep,
    Mean,
    Place,
    Gather,
    GatherMore,
    Raise,
    Air,
    Nothing,
    Measured,
    View,
    Remember,
    Surround,
}
const CODE: [&[u8]; 12] = [
    include_bytes!("../../shaders/estimate_keep.dxil"),
    include_bytes!("../../shaders/estimate_mean.dxil"),
    include_bytes!("../../shaders/estimate_place.dxil"),
    include_bytes!("../../shaders/estimate_gather.dxil"),
    include_bytes!("../../shaders/estimate_gather_more.dxil"),
    include_bytes!("../../shaders/estimate_raise.dxil"),
    include_bytes!("../../shaders/estimate_clear_air.dxil"),
    include_bytes!("../../shaders/estimate_nothing.dxil"),
    include_bytes!("../../shaders/estimate_measured.dxil"),
    include_bytes!("../../shaders/estimate_view.dxil"),
    include_bytes!("../../shaders/estimate_remember.dxil"),
    include_bytes!("../../shaders/estimate_surround.dxil"),
];
const CORNER: &[u8] = include_bytes!("../../shaders/estimate_corner.dxil");
const ANSWER: &[u8] = include_bytes!("../../shaders/estimate_answer.dxil");
const MIRROR: &[u8] = include_bytes!("../../shaders/estimate_mirror.dxil");

/// The bytes of what is kept from frame to frame, as `shaders/estimate.hlsl` has it: the cells and the points.
const CELLS: u64 = 64 * 36;
/// (Behind the cells: the camera, where it was, and the light from 32x32 directions and how far off it is, now and in the frame before.)
const CELL_BYTES: u64 = (79 * CELLS + 2 + 5 + 4 * 32 * 32) * 16;
const POINT_BYTES: u64 = (160 * 90 * 16 + 2) * 16;

type Matrix = [[f32; 4]; 4];

/// The engine's camera, as its constants of 480 bytes have it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    /// From the world's axes to the camera's.
    turned: Matrix,
    eye: [f32; 3],
    /// From the camera to the picture.
    projection: Matrix,
}

pub(super) const VIEW: usize = 480;

impl View {
    /// `None`: they are no camera's.
    pub(super) fn of(bytes: &[u8; VIEW]) -> Option<View> {
        let word = |i: usize| f32::from_le_bytes([bytes[4 * i], bytes[4 * i + 1], bytes[4 * i + 2], bytes[4 * i + 3]]);
        let block = |at: usize| -> Matrix { std::array::from_fn(|r| std::array::from_fn(|c| word(at + 4 * r + c))) };
        let (turned, projection, back) = (block(0), block(16), block(32));
        let along = |i: usize, j: usize| (0..3).map(|k| turned[i][k] * turned[j][k]).sum::<f32>();
        let axes = (0..3).all(|i| (0..3).all(|j| (along(i, j) - f32::from(u8::from(i == j))).abs() < 1e-3 && (turned[i][j] - back[j][i]).abs() < 1e-4));
        let last = [0.0, 0.0, 0.0, 1.0];
        let still = [&turned, &back].iter().all(|m| (0..3).all(|i| m[i][3] == 0.0) && m[3] == last);
        let offset = [word(48), word(49), word(50)];
        let numbers = offset.iter().chain(projection.iter().flatten()).all(|v| v.is_finite());
        if !(axes && still && numbers && projection[0][0] > 0.0 && projection[1][1] > 0.0 && projection[2][3] == -1.0 && projection[3][3] == 0.0) {
            return None;
        }
        Some(View { turned, eye: offset.map(|v| -v), projection })
    }

    /// Its axes in the world: right, up, and back from what it looks at.
    pub(super) fn axes(&self) -> [[f32; 3]; 3] {
        std::array::from_fn(|axis| std::array::from_fn(|i| self.turned[i][axis]))
    }

    pub(super) fn eye(&self) -> [f32; 3] {
        self.eye
    }

    /// Its near plane, and half the picture's width and height at a distance of one.
    pub(super) fn reach(&self) -> [f32; 3] {
        [self.projection[3][2], self.projection[0][0].recip(), self.projection[1][1].recip()]
    }
}

/// What our passes are given.
#[derive(Clone, Copy, Default)]
struct Given {
    level: f32,
    /// Air: the most it scatters, as a multiple of the light around.
    other: f32,
    /// Of the depth.
    size: [u32; 2],
    count: u32,
    decode: f32,
    camera: Option<View>,
    /// What was seen before counts no more.
    forget: bool,
}

/// The words of the shader's `Set`.
const WORDS: usize = 24;

impl Given {
    fn words(&self) -> [u32; WORDS] {
        let mut words = [0; WORDS];
        words[..7].copy_from_slice(&[self.level.to_bits(), self.other.to_bits(), self.size[0], self.size[1], self.count, self.decode.to_bits(), u32::from(self.camera.is_some()) | u32::from(self.forget) << 2]);
        if let Some(v) = &self.camera {
            let [near, half_x, half_y] = v.reach();
            let rows = v.axes().into_iter().chain([v.eye()]).zip([near, half_x, half_y, 0.0]);
            for (to, ([x, y, z], w)) in words[8..].chunks_exact_mut(4).zip(rows) {
                to.copy_from_slice(&[x, y, z, w].map(f32::to_bits));
            }
        }
        words
    }
}

struct Passes {
    signature: ID3D12RootSignature,
    parts: Vec<ID3D12PipelineState>,
    /// For a mirror's view, by the format of what is drawn into.
    mirror: Mutex<Vec<(u32, Option<ID3D12PipelineState>)>>,
    cells: ID3D12Resource,
    points: ID3D12Resource,
    /// The program that answers the rays of the engine's probes, which has a signature of its own.
    answers: (ID3D12RootSignature, ID3D12PipelineState),
}

/// The colours of a mirror's view as its mask was made from them: the texture's object, its description, its number, the view, and the frame.
#[derive(Clone, Copy)]
struct Colours {
    object: usize,
    shape: [u32; 14],
    id: u32,
    words: Option<[u32; 10]>,
    frame: u64,
}

/// What the renderer keeps for it.
pub(super) struct Estimate {
    /// The parts whose rays find nothing in this run, as bits: light is put in their place.
    pub(super) parts: AtomicU32,
    passes: OnceLock<Option<Passes>>,
    colours: Mutex<Option<Colours>>,
    /// The rays of the engine's probes get what was seen where they go.
    probes: bool,
    /// The size of the picture's depth the engine last resolved light by.
    depth: Mutex<Option<[u32; 2]>>,
    /// The frame the rays of the engine's probes last were answered in.
    answered: AtomicU64,
    /// The world's time of day when it was last looked at, in minutes ([`world_time`]).
    time: AtomicU32,
    /// Until this frame what was seen is forgotten.
    anew: AtomicU64,
    /// The roles somebody followed already (for the log).
    said: AtomicU32,
}

/// So many frames long, as the light put there before still is on the surfaces and comes back from them.
const ANEW: u64 = 30;

/// The world's time of day in minutes (`u32::MAX`: not known).
fn world_time() -> u32 {
    static CLOCK: OnceLock<Option<usize>> = OnceLock::new();
    let clock = CLOCK.get_or_init(|| Some(crate::render::hooks::base()? + larp_game::hooks::hooks(crate::title::BUILD)?.weather?.globals.clock));
    let Some(at) = *clock else { return u32::MAX };
    // SAFETY: the game's own clock, there as long as its program is: weekday, day, month, year, hour and minute.
    let [.., hour, minute] = unsafe { std::ptr::read_volatile(at as *const [u32; 6]) };
    if hour < 24 && minute < 60 { hour * 60 + minute } else { u32::MAX }
}

/// Somebody slept, or the story went on at another time: the light that was seen before is gone. (A day of the world lasts 48 minutes.)
pub(super) fn jumped(was: u32, now: u32) -> bool {
    let apart = was.abs_diff(now);
    was.max(now) < 1440 && apart.min(1440 - apart) > 30
}

impl Estimate {
    /// `left_out`: the parts whose rays find nothing.
    pub(super) fn new(left_out: u32) -> Estimate {
        // (`LARP_RT_ESTIMATE=off` leaves the engine's own light, to compare.)
        let on = std::env::var("LARP_RT_ESTIMATE").map_or(true, |v| v.trim() != "off");
        // (`LARP_RT_PROBES=off` puts the estimate over the picture, as before there was light by the engine's probes.)
        let probes = std::env::var("LARP_RT_PROBES").map_or(true, |v| v.trim() != "off");
        Estimate { parts: AtomicU32::new(if on { left_out } else { 0 }), passes: OnceLock::new(), colours: Mutex::default(), probes, depth: Mutex::default(), answered: AtomicU64::new(u64::MAX), time: AtomicU32::new(u32::MAX), anew: AtomicU64::new(0), said: AtomicU32::new(0) }
    }
}

// SAFETY: D3D12 objects are free-threaded; the rest is behind locks.
unsafe impl Send for Estimate {}
// SAFETY: as above.
unsafe impl Sync for Estimate {}

fn code(bytes: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() }
}

impl Passes {
    fn new(device: &ID3D12Device) -> Result<Passes, String> {
        // SAFETY: plain creations; programs of ours, whose root signature stands in each of them.
        let (signature, parts, answers) = unsafe {
            let signature: ID3D12RootSignature = device.CreateRootSignature(0, CODE[0]).map_err(err("the light estimate's root signature"))?;
            let own: ID3D12RootSignature = device.CreateRootSignature(0, ANSWER).map_err(err("the root signature for the rays of probes"))?;
            let make = |signature: &ID3D12RootSignature, bytes: &[u8]| {
                let mut desc =
                    D3D12_COMPUTE_PIPELINE_STATE_DESC { pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())), CS: code(bytes), ..Default::default() };
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
                std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
                made.map_err(err("a program of the light estimate"))
            };
            let parts = CODE.iter().map(|c| make(&signature, c)).collect::<Result<Vec<_>, _>>()?;
            let answer = make(&own, ANSWER)?;
            (signature, parts, (own, answer))
        };
        // (New memory of the card's is nought: nothing is kept yet, which the programs ask first.)
        Ok(Passes { signature, parts, mirror: Mutex::default(), cells: own_buffer(device, CELL_BYTES)?, points: own_buffer(device, POINT_BYTES)?, answers })
    }

    /// The pipeline that adds light into a target of `format`.
    fn mirror(&self, device: &ID3D12Device, format: u32) -> Option<ID3D12PipelineState> {
        let mut made = self.mirror.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, p)) = made.iter().find(|m| m.0 == format) {
            return p.clone();
        }
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ONE,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: 0xf,
            ..Default::default()
        };
        let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
        formats[0] = DXGI_FORMAT(format as i32);
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(self.signature.clone())),
            VS: code(CORNER),
            PS: code(MIRROR),
            BlendState: blend,
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, DepthClipEnable: true.into(), ..Default::default() },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            RTVFormats: formats,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        // SAFETY: the description names programs and a signature that live for the call.
        let p = unsafe { device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc) };
        // SAFETY: made above, and not used again.
        unsafe { std::mem::ManuallyDrop::drop(&mut desc.pRootSignature) };
        let p = p.inspect_err(|e| tracing::warn!("light estimate, a mirror: none into format {format}: {e}")).ok();
        made.push((format, p.clone()));
        p
    }
}

/// What our programs wrote is there for the next; with `all` what anybody did before is over (a mirror's pixels read our cells).
fn barrier(list: &ID3D12GraphicsCommandList7, all: bool) {
    let (sync, access) = if all {
        (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON)
    } else {
        (D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS)
    };
    let all = D3D12_GLOBAL_BARRIER { SyncBefore: sync, SyncAfter: sync, AccessBefore: access, AccessAfter: access };
    let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &all } };
    // SAFETY: a list of the caller's; the barrier lives for the call.
    unsafe { list.Barrier(&[group]) };
}

/// The formats of a depth texture; 32 bits of depth alone if `whole`.
fn is_depth(format: u32, whole: bool) -> bool {
    matches!(pc_format(format), 19 | 20 | 39 | 40) || !whole && matches!(pc_format(format), 44 | 45)
}

/// A texture at an entry.
struct Seen {
    slot: u32,
    object: usize,
    tex: Arc<Tex>,
    words: Option<[u32; 10]>,
}

impl Seen {
    fn size(&self) -> [u32; 2] {
        [self.tex.title.width as u32, self.tex.title.height]
    }
    /// It is the depth of a depth texture, not its stencil.
    fn shows_depth(&self, whole: bool) -> bool {
        let t = &self.tex.title;
        is_depth(t.format, whole) && !t.volume() && t.samples == 1 && self.tex.view(self.words.as_ref(), false).is_some_and(|(w, part)| part.plane == 0 && w[1] == 4)
    }
}

impl Recorder {
    /// What the program of the last draw or dispatch does that something of ours follows, while nothing is built for rays.
    #[inline]
    pub(super) fn role(&self) -> Option<Role> {
        let role = self.program.as_ref()?.1.role?;
        (self.r.estimate.parts.load(Relaxed) & role.part().bit() != 0).then_some(role)
    }

    /// What a program of the engine's has at an entry, if it is a texture of the card's.
    ///
    /// # Safety
    /// Behind [`Recorder::arguments`] for it.
    unsafe fn seen(&mut self, n: usize, roots: &Roots, (param, entry): Place) -> Option<Seen> {
        let i = roots.table_at(param)?;
        // SAFETY: the caller's: the records are bound now.
        let (slot, says) = unsafe {
            let record = self.cell(n, i, entry).record;
            if record == 0 {
                return None;
            }
            (self.slot_of(n, i, entry), self.r.views.read(record)?)
        };
        let (object, words) = match says {
            Says::Shader { resource, desc } | Says::Unordered { resource, desc } => (resource.object, desc),
            Says::Placed { resource, desc, .. } if resource[0] != D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                let address = self.r.space.title_address(u64::from(desc[10]) | u64::from(desc[11]) << 32);
                let object = self.r.textures.target_at(address).or_else(|| self.r.textures.copied_at(address))?;
                (object, desc[..10].try_into().ok())
            }
            _ => return None,
        };
        Some(Seen { slot, object, tex: self.r.textures.get(object)?, words })
    }

    /// The first texture a program reads (two dimensions, no whole numbers) that `fits`; else the first that does of what it takes from the heap by
    /// its number alone. Programs of ours without a form with registers take all their textures so, and only `fits` tells what those are.
    ///
    /// # Safety
    /// As [`Self::seen`].
    unsafe fn read_by(&mut self, n: usize, roots: &Roots, plan: &Plan, fits: impl Fn(&Seen) -> bool) -> Option<Seen> {
        const FLAT: u8 = 2;
        let views = plan.stages.iter().flat_map(|s| &s.srvs).flat_map(|run| &run.views).filter(|(_, v)| v.shape == FLAT).map(|(_, v)| (v.slot, v.entry));
        for place in views.chain(plan.slot_entries.iter().copied()) {
            // SAFETY: the caller's.
            if let Some(seen) = unsafe { self.seen(n, roots, place) }.filter(&fits) {
                return Some(seen);
            }
        }
        None
    }

    fn passes<'a>(&self) -> Option<&'a Passes> {
        let r = self.shared();
        let make = || Passes::new(&r.device).inspect_err(|e| tracing::warn!("light estimate: none: {e}")).ok();
        r.estimate.passes.get_or_init(make).as_ref()
    }

    /// Whether the program of [`Role::Misses`] is left out: nearly every ray comes to it, and floors seen at a slant would be white with the sky.
    pub(super) fn misses_nothing(&self, pipe: Pipe) -> bool {
        ctx!(self, pipe.values().1, u32) < WATER
    }

    /// In place of that program: what its rays reflect is nothing.
    ///
    /// # Safety
    /// As [`Self::follow`].
    pub(super) unsafe fn reflect_nothing(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe) {
        // SAFETY: the caller's.
        unsafe {
            let Some(roots) = pipe.roots(self.ctx) else { return };
            let image = self.seen(1, &roots, written(Role::Misses));
            match image.filter(|i| pc_format(i.tex.title.format) == 26 && !i.tex.title.volume()) {
                Some(image) => self.run_passes(list, &image, image.slot, Given::default(), &[(Part::Nothing, image.size().map(|s| s.div_ceil(8)), 1)]),
                None => self.r.why("reflections without rays: no picture to clear"),
            }
        }
    }

    /// Passes of ours over `image`, with `depth` (a slot). The list's state for dispatches is ours then.
    unsafe fn run_passes(&mut self, list: &ID3D12GraphicsCommandList7, image: &Seen, depth: u32, given: Given, parts: &[(Part, [u32; 2], u32)]) {
        let Some(p) = self.passes() else { return };
        let views = self.r.views.clone();
        let words = given.words();
        let camera: &[(Part, [u32; 2], u32)] = if given.camera.is_some() { &[(Part::View, [1, 1], 1)] } else { &[] };
        // SAFETY: a list with the views' heap; the engine's program has just used what the two slots show, in the layouts they need; buffers and
        // programs that live as long as the renderer.
        unsafe {
            self.overlap.clear();
            list.SetComputeRootSignature(&p.signature);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, views.card(depth));
            list.SetComputeRootDescriptorTable(2, views.card(image.slot));
            list.SetComputeRootUnorderedAccessView(3, p.cells.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(4, p.points.GetGPUVirtualAddress());
            // (No program of ours in use here reads the rays of reflections.)
            list.SetComputeRootDescriptorTable(5, views.card(depth));
            for &(part, [x, y], z) in camera.iter().chain(parts) {
                self.mark(MARK | part as u64, || format!("light estimate: {part:?}"));
                list.SetPipelineState(&p.parts[part as usize]);
                list.Dispatch(x, y, z);
                barrier(list, false);
            }
        }
        self.forget_state(1);
    }

    /// The camera the engine's program resolves light for.
    ///
    /// # Safety
    /// As [`Self::follow`].
    unsafe fn camera(&mut self, roots: &Roots, places: &[Place]) -> Option<View> {
        places.iter().find_map(|&(param, entry)| {
            // SAFETY: the caller's; so many bytes are read into as many of ours.
            unsafe {
                let record = self.cell(1, roots.table_at(param)?, entry).record;
                let says = if record == 0 { None } else { self.r.views.read(record) };
                let Some(Says::Constant { address, size }) = says else { return None };
                let space = &self.r.space;
                let mut bytes = [0u8; VIEW];
                let read = size as usize >= VIEW && space.read(space.title_address(address), bytes.as_mut_ptr(), VIEW as u64);
                if read { View::of(&bytes) } else { None }
            }
        })
    }

    /// The pipeline and the arguments of one kind are set anew for the engine's next work.
    fn forget_state(&mut self, n: usize) {
        self.state = 0;
        self.sets[n].anew(0);
    }

    fn say_once(&self, role: Role, size: [u32; 2]) {
        let bit = 1 << role as u32;
        if self.r.estimate.said.fetch_or(bit, Relaxed) & bit == 0 {
            tracing::info!("light estimate: follows the engine's program that {role:?}, {}x{}", size[0], size[1]);
        }
    }

    /// Behind a dispatch of the engine's program of `role`, with nothing built for rays.
    ///
    /// # Safety
    /// The dispatch was recorded just now, with [`Recorder::arguments`]; the context's thread.
    pub(super) unsafe fn follow(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe, plan: &Plan, role: Role) {
        const GATHERED: [(Part, [u32; 2], u32); 3] = [(Part::Place, [8, 9], 1), (Part::Gather, [5, 90], 1), (Part::GatherMore, [450, 1], 1)];
        let probes = self.r.estimate.probes;
        let resolves = matches!(role, Role::Resolves | Role::ResolvesFurther);
        if !(resolves || role == Role::Probes && probes || matches!(role, Role::Keeps | Role::Air | Role::Transparent | Role::Measures)) {
            return;
        }
        // SAFETY: the caller's.
        unsafe {
            let Some(roots) = pipe.roots(self.ctx) else { return };
            if role == Role::Measures {
                return self.light_measured(list, pipe, &roots);
            }
            if role == Role::Probes {
                return self.answer_rays(list, pipe, &roots);
            }
            let volume = matches!(role, Role::Air | Role::Transparent);
            let format = if resolves { 42 } else { 26 };
            let image = self.seen(1, &roots, written(role));
            let Some(image) = image.filter(|i| pc_format(i.tex.title.format) == format && i.tex.title.volume() == volume) else {
                return self.r.why(&format!("light estimate: not where the engine {role:?}: another picture"));
            };
            let size = image.size();
            let groups = size.map(|s| s.div_ceil(8));
            match role {
                _ if resolves => {
                    let Some(depth) = self.read_by(1, &roots, plan, |s| s.shows_depth(false) && s.size() == size) else {
                        return self.r.why("light estimate: no depth of the picture's size where the engine resolves its light");
                    };
                    *self.r.estimate.depth.lock().unwrap_or_else(|e| e.into_inner()) = Some(size);
                    // (With their rays answered the engine has made the light itself.)
                    let answered = self.r.estimate.answered.load(Relaxed) == self.r.space.frames();
                    let parts = [GATHERED[0], GATHERED[1], GATHERED[2], (Part::Raise, groups, 1)];
                    let parts = &parts[..parts.len() - usize::from(answered)];
                    let camera = if probes { self.camera(&roots, &CAMERA) } else { None };
                    if camera.is_none() && probes {
                        self.r.why("light estimate: no camera where the engine resolves its light");
                    }
                    let (now, frame) = (world_time(), self.r.space.frames());
                    if jumped(self.r.estimate.time.swap(now, Relaxed), now) {
                        tracing::info!("light estimate: the world's clock jumped to {}:{:02}, what was seen before is forgotten", now / 60, now % 60);
                        self.r.estimate.anew.store(frame + ANEW, Relaxed);
                    }
                    let forget = frame < self.r.estimate.anew.load(Relaxed);
                    self.run_passes(list, &image, depth.slot, Given { level: SHARE, size, camera, forget, ..Given::default() }, parts);
                }
                Role::Keeps => {
                    let parts = [(Part::Keep, [64, 36], 1), (Part::Mean, [1, 1], 1), (Part::Remember, [32, 1], 1), (Part::Surround, [32, 1], 1)];
                    self.run_passes(list, &image, image.slot, Given { level: SHARE, size, ..Given::default() }, if probes { &parts } else { &parts[..2] });
                }
                _ => self.run_passes(list, &image, image.slot, Given { level: SHARE, other: AIR, size, ..Given::default() }, &[(Part::Air, groups, image.tex.title.depth.div_ceil(2))]),
            }
            self.say_once(role, size);
        }
    }

    /// The light the engine measured is no less than the light around.
    unsafe fn light_measured(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe, roots: &Roots) {
        // SAFETY: the caller's: the engine's program wrote these bytes just now.
        unsafe {
            let (param, entry) = written(Role::Measures);
            let Some(i) = roots.table_at(param) else { return };
            let record = self.cell(1, i, entry).record;
            let Some((address, bytes)) = (record != 0).then(|| self.r.views.bytes_shown(record)).flatten() else {
                return self.r.why("light estimate: no bytes where the engine measures light");
            };
            let count = ctx!(self, pipe.values().1, u32).min(u32::try_from(bytes / MEASURED).unwrap_or(u32::MAX));
            let at = self.r.space.va(address);
            let Some(p) = self.passes().filter(|_| count != 0 && at != 0) else { return };
            let words = Given { level: SHARE * MEASURED_TIMES, count, ..Given::default() }.words();
            self.overlap.clear();
            list.SetComputeRootSignature(&p.signature);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootUnorderedAccessView(3, p.cells.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(4, at);
            list.SetPipelineState(&p.parts[Part::Measured as usize]);
            list.Dispatch(count.div_ceil(32), 1, 1);
            barrier(list, false);
            self.forget_state(1);
            self.say_once(Role::Measures, [count, 1]);
        }
    }

    /// Behind the program that gives rays of the engine's probes that found nothing the sky's light: that of what was seen where they go.
    ///
    /// # Safety
    /// As [`Self::follow`].
    unsafe fn answer_rays(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe, roots: &Roots) {
        // SAFETY: the caller's: the engine's program read and wrote all this just now, but for the camera and the constants, which are read here;
        // buffers of the sizes that program takes them for, and a program of ours that lives as long as the renderer.
        unsafe {
            let Some(camera) = self.camera(roots, &CAMERA_OF_PROBES) else { return self.r.why("light estimate: no camera where the engine's probes miss") };
            let Some(size) = *self.r.estimate.depth.lock().unwrap_or_else(|e| e.into_inner()) else { return };
            let mut shown = |(param, entry): Place| {
                let record = self.cell(1, roots.table_at(param)?, entry).record;
                let (address, bytes) = (record != 0).then(|| self.r.views.bytes_shown(record)).flatten()?;
                Some((address, bytes, self.r.space.va(address))).filter(|s| s.2 != 0)
            };
            let ((constants, word), mut stride) = (LISTS_OF_PROBES, [0u8; 4]);
            let (of, light, read) = (shown(constants), shown(LIGHT_OF_RAYS), READ_OF_PROBES.map(&mut shown));
            let of = of.filter(|s| s.1 >= word + 4 && self.r.space.read(s.0 + word, stride.as_mut_ptr(), 4));
            let (Some(_), Some(light), [Some(a), Some(b), Some(c), Some(d), Some(e), Some(f)]) = (of, light, read) else {
                return self.r.why("light estimate: not the buffers it knows where the engine's probes miss");
            };
            let count = u32::from_le_bytes(stride).wrapping_mul(ctx!(self, pipe.values().1, u32));
            let Some(p) = self.passes().filter(|_| u64::from(count) * 2 + 2 <= a.1) else { return };
            let words = Given { level: SHARE, count, size, camera: Some(camera), ..Given::default() }.words();
            self.mark(MARK | 0xff, || "light estimate: Answer".into());
            self.overlap.clear();
            list.SetComputeRootSignature(&p.answers.0);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootUnorderedAccessView(1, p.cells.GetGPUVirtualAddress());
            for (i, at) in [a, b, c, d, e, f].iter().enumerate() {
                list.SetComputeRootShaderResourceView(2 + i as u32, at.2);
            }
            list.SetComputeRootUnorderedAccessView(8, light.2);
            list.SetPipelineState(&p.answers.1);
            // (As many as there may be; those past the list's end do nothing.)
            list.Dispatch(((light.1 / 4) as u32).div_ceil(32).min(65535), 1, 1);
            barrier(list, false);
            self.forget_state(1);
            self.r.estimate.answered.store(self.r.space.frames(), Relaxed);
            self.say_once(Role::Probes, size);
        }
    }

    /// Behind the draw that makes the mask of a mirror's view: which texture its colours are.
    ///
    /// # Safety
    /// As [`Self::follow`], for a draw.
    pub(super) unsafe fn note_mirror(&mut self, plan: &Plan) {
        // SAFETY: the caller's.
        unsafe {
            let Some(roots) = Pipe::Graphics.roots(self.ctx) else { return };
            let colours = self.read_by(0, &roots, plan, |s| matches!(pc_format(s.tex.title.format), 27..=29));
            let Some(c) = colours else { return self.r.why("light estimate, a mirror: a mask without colours") };
            let Some(What::Texture { desc, .. }) = resources::what(c.object) else { return };
            let noted = Colours { object: c.object, shape: desc, id: c.tex.id, words: c.words, frame: self.r.space.frames() };
            *self.r.estimate.colours.lock().unwrap_or_else(|e| e.into_inner()) = Some(noted);
        }
    }

    /// Before the sky is drawn into a mirror's view, which is lit by then: the light around on its colours, within the sky's viewport and scissor.
    /// Whether something was recorded: the engine's targets, state and arguments have to be set again.
    ///
    /// # Safety
    /// Behind [`Recorder::bind_targets`] and [`Recorder::fixed_state`] for the sky's draw.
    pub(super) unsafe fn light_mirror(&mut self, list: &ID3D12GraphicsCommandList7) -> bool {
        let r = self.shared();
        let noted = *r.estimate.colours.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = noted.filter(|c| c.frame == r.space.frames()) else {
            r.why("light estimate, a mirror: no colours of the view in this frame");
            return false;
        };
        let Some(from) = r.textures.get(c.object).filter(|t| t.id == c.id) else { return false };
        let view = ctx!(self, at::TARGETS, usize);
        if view == 0 {
            return false;
        }
        // SAFETY: the target the engine has bound.
        let Ok((to, target)) = (unsafe { self.targets.get(&r.textures, view, false) }) else { return false };
        let (handle, format) = (target.at, target.format);
        let decode = match from.view(c.words.as_ref(), false).map(|(w, _)| w[0]) {
            Some(28) => 1.0f32,
            Some(29) => 0.0,
            _ => return false,
        };
        let flat = |t: &Tex| t.title.samples == 1 && !t.title.volume();
        if to.id == from.id || (to.title.width, to.title.height) != (from.title.width, from.title.height) || !flat(&to) || !flat(&from) {
            r.why("light estimate, a mirror: the lit picture and the colours do not match");
            return false;
        }
        let Some((p, pipeline)) = self.passes().and_then(|p| Some((p, p.mirror(&r.device, format)?))) else { return false };
        let slot = self.ring_slots(1);
        r.views.own(slot, c.object, &c.shape, c.words.as_ref(), false);
        self.tracker.visit(&from, Range::whole(&from));
        self.tracker.memory();
        self.overlap.emit(&mut self.tracker, list);
        let words = Given { level: SHARE, decode, ..Given::default() }.words();
        // SAFETY: an open list with the views' heap; the colours are at home, the target is one; buffers and programs that live as long as the renderer.
        unsafe {
            list.SetGraphicsRootSignature(&p.signature);
            list.SetPipelineState(&pipeline);
            list.SetGraphicsRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetGraphicsRootDescriptorTable(1, r.views.card(slot));
            list.SetGraphicsRootUnorderedAccessView(3, p.cells.GetGPUVirtualAddress());
            list.SetGraphicsRootUnorderedAccessView(4, p.points.GetGPUVirtualAddress());
            list.OMSetRenderTargets(1, Some(&handle), false, None);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.DrawInstanced(3, 1, 0, 0);
        }
        self.tracker.after_visit(&from, Range::whole(&from));
        self.targets_of = None;
        self.fixed.topology = None;
        self.forget_state(0);
        self.say_once(Role::MirrorSky, [to.title.width as u32, to.title.height]);
        true
    }
}

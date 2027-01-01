//! The card this renderer draws with (`docs/PC_RENDER.md`, "The card"): which one, what it has to be able to do, its device.
//!
//! A console has one chip, and the game was built for it. A PC has any card or several, so what the game takes for granted is asked here, once and
//! before anything is made: a card that is not enough is named together with all it lacks.
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, PCSTR};

use super::{crash, driver_profile, sampler_places, streamline, unlock};
use crate::d3d::err;

/// What this renderer cannot do without, as far as a device says it can.
#[derive(Clone, Copy, Debug, Default)]
struct Can {
    /// Shader models, 0x66 and so on; the tiers of the rest.
    model: i32,
    binding: i32,
    tiles: i32,
    mesh: i32,
    rays: i32,
    barriers: bool,
    in_place: bool,
}

/// What the device says about one group of what it can; noughts if it does not know the group.
///
/// # Safety
/// `T` is the structure for `group`.
unsafe fn asked<T: Default>(device: &ID3D12Device, group: D3D12_FEATURE) -> T {
    let mut said = T::default();
    // SAFETY: the caller's: a structure of the size the query writes.
    let known = unsafe { device.CheckFeatureSupport(group, (&raw mut said).cast(), size_of::<T>() as u32) }.is_ok();
    if known { said } else { T::default() }
}

impl Can {
    fn of(device: &ID3D12Device) -> Can {
        // (This one says how much of what it is asked for there is.)
        let mut model = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
        // SAFETY: plain queries, each with the structure it is for.
        unsafe {
            let known = device.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, (&raw mut model).cast(), size_of_val(&model) as u32).is_ok();
            let plain: D3D12_FEATURE_DATA_D3D12_OPTIONS = asked(device, D3D12_FEATURE_D3D12_OPTIONS);
            Can {
                model: if known { model.HighestShaderModel.0 } else { 0 },
                binding: plain.ResourceBindingTier.0,
                tiles: plain.TiledResourcesTier.0,
                mesh: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS7>(device, D3D12_FEATURE_D3D12_OPTIONS7).MeshShaderTier.0,
                rays: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>(device, D3D12_FEATURE_D3D12_OPTIONS5).RaytracingTier.0,
                barriers: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>(device, D3D12_FEATURE_D3D12_OPTIONS12).EnhancedBarriersSupported.as_bool(),
                in_place: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>(device, D3D12_FEATURE_D3D12_OPTIONS16).GPUUploadHeapSupported.as_bool(),
            }
        }
    }

    fn lacks(&self) -> Vec<&'static str> {
        [
            (self.model >= D3D_SHADER_MODEL_6_6.0, "programs of shader model 6.6"),
            (self.binding >= D3D12_RESOURCE_BINDING_TIER_3.0, "room for a million views at once (resource binding tier 3)"),
            (self.tiles >= D3D12_TILED_RESOURCES_TIER_2.0, "memory filled in piece by piece (tiled resources tier 2)"),
            (self.mesh >= D3D12_MESH_SHADER_TIER_1.0, "mesh shaders"),
            (self.rays >= D3D12_RAYTRACING_TIER_1_1.0, "ray tracing out of ordinary programs (DXR 1.1)"),
            (self.barriers, "enhanced barriers"),
            (self.in_place, "memory the processor writes in place (is Resizable BAR on in the computer's firmware?)"),
        ]
        .into_iter()
        .filter(|(can, _)| !can)
        .map(|(_, what)| what)
        .collect()
    }
}

pub(super) const INTEL: u32 = 0x8086;

/// The card's device and the queue for graphics, once [`make`] has made them, and the bytes of memory it has.
pub(super) struct Card {
    pub(super) device: ID3D12Device,
    pub(super) graphics: ID3D12CommandQueue,
    pub(super) memory: u64,
    /// (Kept, so that the samplers keep their places.)
    _samplers: Vec<ID3D12RootSignature>,
}

static CARD: OnceLock<Card> = OnceLock::new();
/// Who made the card (0: there is none yet).
static VENDOR: AtomicU32 = AtomicU32::new(0);

pub(super) fn get() -> Option<&'static Card> {
    CARD.get()
}

/// Who made the card. (Tests draw with the first one there is.)
pub(super) fn vendor() -> u32 {
    #[cfg(test)]
    if VENDOR.load(Relaxed) == 0 {
        return cards().ok().and_then(|all| all.first().map(|(_, said)| said.VendorId)).unwrap_or(0);
    }
    VENDOR.load(Relaxed)
}

/// Whether programs can ask for waves of 16 lanes. (Intel's can; NVIDIA's have 32 alone, AMD's 32 and 64.)
pub(super) fn waves_of_16(device: &ID3D12Device) -> bool {
    // SAFETY: the structure this query writes.
    let lanes: D3D12_FEATURE_DATA_D3D12_OPTIONS1 = unsafe { asked(device, D3D12_FEATURE_D3D12_OPTIONS1) };
    lanes.WaveOps.as_bool() && (lanes.WaveLaneCountMin..=lanes.WaveLaneCountMax).contains(&16)
}

pub(super) fn intel() -> bool {
    vendor() == INTEL
}

/// Whether the card shares system memory with the CPU (integrated GPU / UMA).
pub(super) fn is_uma(device: &ID3D12Device) -> bool {
    // SAFETY: a plain query, with the structure it is for.
    unsafe { asked::<D3D12_FEATURE_DATA_ARCHITECTURE>(device, D3D12_FEATURE_ARCHITECTURE) }.UMA.as_bool()
}

/// Whether the card supports anisotropic filtering with point mip sampling (`0x54`).
pub(super) fn aniso_point_mip(device: &ID3D12Device) -> bool {
    // SAFETY: a plain query, with the structure it is for.
    unsafe { asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS19>(device, D3D12_FEATURE_D3D12_OPTIONS19) }
        .AnisoFilterWithPointMipSupported
        .as_bool()
}

pub(super) fn nvidia() -> bool {
    vendor() == driver_profile::NVIDIA
}

/// A way of ours that is for Intel's cards, if the variable `name` does not say `0` or `1`.
pub(super) fn for_intel(name: &str) -> bool {
    said(name).unwrap_or_else(intel)
}

/// Whether the driver may draw with root constants of an earlier draw. NVIDIA's does: it makes versions of a program with the constants it has seen
/// for a while built in, and picks one of them for draws with others (`docs/NVIDIA_EGPU.md`, "The hanging lines"). `LARP_PC_RENDER_STALE=0` or `1`
/// says it in its place.
pub(super) fn stale_constants() -> bool {
    said("LARP_PC_RENDER_STALE").unwrap_or_else(nvidia)
}

fn said(name: &str) -> Option<bool> {
    match std::env::var(name).as_deref().map(str::trim) {
        Ok("0") => Some(false),
        Ok("1") => Some(true),
        _ => None,
    }
}

/// What this process has of the card's own memory, and how much of it Windows gives it (beyond that, some of it is put away elsewhere).
pub(super) fn memory_used() -> Option<[u64; 2]> {
    let [used, room] = memory_of(DXGI_MEMORY_SEGMENT_GROUP_LOCAL)?;
    Some([used, room.min(shared_cap())])
}

/// The most of the PC's memory an integrated Intel card is allowed to count as its room, in bytes: 7.9 GiB unless `LARP_UMA_VRAM_CAP_MB` says another
/// size (`0`: no cap). Windows gives such a card a budget of what the player lets it share (12 to 13 GB of 15.6 GB on the Arc 130V), and the reclaim
/// that waits for the budget to run short (`short`, kept memory going back at once, textures placed beside the card) then comes only when the PC pages.
/// Counting less room makes the same lossless reclaim start earlier. It frees memory that is only kept; it refuses nothing, and what the game needs
/// is still given.
pub(super) fn shared_cap() -> u64 {
    static CAP: OnceLock<u64> = OnceLock::new();
    *CAP.get_or_init(|| {
        let asked = std::env::var("LARP_UMA_VRAM_CAP_MB").ok().and_then(|text| text.trim().parse::<u64>().ok());
        let uma_intel = get().is_some_and(|card| intel() && is_uma(&card.device));
        match asked {
            Some(0) => u64::MAX,
            Some(mb) => mb.max(2048) << 20,
            _ if uma_intel => 7900 << 20,
            _ => u64::MAX,
        }
    })
}

/// What Windows gives the card, or the cap if that is less.
pub(super) fn capped(room: u64) -> u64 {
    room.min(shared_cap())
}

/// How long each of the card's engines has worked for this process so far, in tenths of a microsecond, as Windows counts it for any card.
pub(super) fn worked() -> Option<Vec<u64>> {
    // SAFETY: a plain question.
    worked_on(unsafe { get()?.device.GetAdapterLuid() })
}

fn worked_on(card: windows::Win32::Foundation::LUID) -> Option<Vec<u64>> {
    use windows_sys::Wdk::Graphics::Direct3D::*;
    use windows_sys::Win32::Foundation::LUID;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let ask = |kind, node| {
        let mut asked = D3DKMT_QUERYSTATISTICS { Type: kind, AdapterLuid: LUID { LowPart: card.LowPart, HighPart: card.HighPart }, ..Default::default() };
        asked.Anonymous.QueryProcessNode = D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: node };
        // SAFETY: a question about this process, with room for the answer.
        let answer = unsafe {
            asked.hProcess = GetCurrentProcess();
            D3DKMTQueryStatistics(&raw mut asked)
        };
        (answer >= 0).then_some(asked.QueryResult)
    };
    // SAFETY: the parts of the answers that were asked for.
    unsafe {
        let engines = ask(D3DKMT_QUERYSTATISTICS_ADAPTER, 0)?.AdapterInformation.NodeCount;
        (0..engines.min(64)).map(|i| Some(ask(D3DKMT_QUERYSTATISTICS_PROCESS_NODE, i)?.ProcessNodeInformation.RunningTime.max(0) as u64)).collect()
    }
}

/// Minimum and maximum of what Windows gives us that is left free before the card's memory is short.
const SHORT: u64 = 768 << 20;
const SHORT_MAX: u64 = 1280 << 20;
static IS_SHORT: AtomicBool = AtomicBool::new(false);

/// What must be left free of `room` before the card's memory is not short: an eighth of it, at least 768 MiB and at most 1280 MiB.
pub(super) fn short_margin(room: u64) -> u64 {
    (room / 8).clamp(SHORT, SHORT_MAX)
}

/// A frame ended: whether the card's memory is short is looked at anew.
pub(super) fn look() {
    IS_SHORT.store(memory_used().is_some_and(|[used, room]| used + short_margin(room) > room), Relaxed);
}

/// Whether the card's memory is short: what is only kept for the next one who might want it goes back at once then.
pub(super) fn short() -> bool {
    IS_SHORT.load(Relaxed)
}

/// What is kept for so long with nothing in it is not wanted any more.
const KEPT: Duration = Duration::from_secs(5);

/// Whether memory nothing has been in since then goes back to the card. (By the clock and not by frames alone: those are longest when there is not
/// enough memory.)
pub(super) fn is_done_with(since: Instant) -> bool {
    short() || since.elapsed() >= KEPT
}

/// This memory of the card's is to stay there when there is not enough for everybody. Windows puts away what counts least, and what it put away lies
/// in ordinary memory then, which the card reads fifty times slower, long after there is room again. By itself it holds textures that are drawn to
/// above all the rest; what a frame cannot do without comes to them or above them (`above`), and the textures of the files are the first to go.
pub(super) fn stays(device: &ID3D12Device, heap: &ID3D12Heap, above: bool) {
    let how = if above { D3D12_RESIDENCY_PRIORITY_MAXIMUM } else { D3D12_RESIDENCY_PRIORITY_HIGH };
    // SAFETY: a live heap; both lists live for the call. (If it fails the heap counts as others do.)
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &heap.cast().ok(), &how)) };
}

/// The bytes in the card's memory, how many there is room for, and how many lie beside it: ordinary memory the card reads, slowly. Some are there on
/// purpose, and what was put away for want of room comes on top.
pub(super) fn memory() -> Option<[u64; 3]> {
    let ([used, room], [beside, _]) = (memory_used()?, memory_of(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL)?);
    Some([used, room, beside])
}

/// The same in a few words, for the log.
pub(super) fn memory_line([used, room, beside]: [u64; 3]) -> String {
    format!("{} of {} MiB on the card, {} beside it", used >> 20, room >> 20, beside >> 20)
}

/// What this process has of one kind of memory, and what Windows gives it.
fn memory_of(kind: DXGI_MEMORY_SEGMENT_GROUP) -> Option<[u64; 2]> {
    static ADAPTER: OnceLock<Option<IDXGIAdapter3>> = OnceLock::new();
    let device = &get()?.device;
    // SAFETY: plain creations and questions.
    let adapter = ADAPTER.get_or_init(|| unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        factory.EnumAdapterByLuid(device.GetAdapterLuid()).ok()
    });
    let mut said = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: as above.
    unsafe { adapter.as_ref()?.QueryVideoMemoryInfo(0, kind, &mut said) }.ok()?;
    Some([said.CurrentUsage, said.Budget])
}

/// The cards of this PC, the one Windows (or the player, in its settings) wants for a game first. (`LARP_PC_CARD=2`: the second one first, for a test on a PC with
/// two.)
fn cards() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)>, String> {
    // SAFETY: plain creations and queries.
    unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(err("the list of graphics cards"))?;
        let all = (0..).map_while(|i| factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok());
        let mut all: Vec<_> = all
            .filter_map(|card| card.GetDesc1().ok().map(|said| (card, said)))
            // (Windows lists a program that draws on the processor among them.)
            .filter(|(_, said)| said.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .collect();
        let wanted = std::env::var("LARP_PC_CARD").ok().and_then(|n| n.trim().parse::<usize>().ok()).unwrap_or(1).saturating_sub(1);
        if wanted < all.len() {
            all.rotate_left(wanted);
        }
        Ok(all)
    }
}

/// What is to watch over the device has to be there before it: the debug layer (`LARP_D3D12_DEBUG`) and the record of what the card was at when
/// it stopped (`LARP_D3D12_DRED`, [`crash`]). Both cost speed.
fn watched() {
    // SAFETY: plain calls, before there is a device.
    unsafe {
        if std::env::var_os("LARP_D3D12_DEBUG").is_some() {
            let mut layer: Option<ID3D12Debug> = None;
            match D3D12GetDebugInterface(&mut layer) {
                Ok(()) => layer.iter().for_each(|l| l.EnableDebugLayer()),
                Err(e) => tracing::warn!(error = %e, "PC renderer: there is no debug layer of Direct3D on this PC (LARP_D3D12_DEBUG)"),
            }
        }
        if crash::watched() {
            let mut record: Option<ID3D12DeviceRemovedExtendedDataSettings> = None;
            match D3D12GetDebugInterface(&mut record) {
                Ok(()) => record.iter().for_each(|r| {
                    if crash::on() {
                        r.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                    }
                    r.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                }),
                Err(e) => tracing::warn!(error = %e, "PC renderer: there is no record of what the card does (LARP_D3D12_DRED)"),
            }
        }
    }
}

/// A message of the debug layer's without its numbers: one says the same of many objects.
fn kind(text: &str) -> String {
    let number = |word: &str| word.starts_with("0x") || word.bytes().all(|c| c.is_ascii_digit());
    text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !number(word)).collect::<Vec<_>>().join(" ")
}

/// What the debug layer says goes into the log: what it says of many objects for the first two of them, and so many different things at the most.
fn hear(device: &ID3D12Device) {
    const TIMES: usize = 2;
    const KINDS: usize = 500;
    unsafe extern "system" fn said(_: D3D12_MESSAGE_CATEGORY, severity: D3D12_MESSAGE_SEVERITY, id: D3D12_MESSAGE_ID, text: PCSTR, _: *mut c_void) {
        static HEARD: Mutex<BTreeMap<(i32, String), usize>> = Mutex::new(BTreeMap::new());
        if severity.0 > D3D12_MESSAGE_SEVERITY_WARNING.0 {
            return;
        }
        // SAFETY: the layer's text, there until this returns.
        let text = unsafe { text.to_string() }.unwrap_or_default();
        let mut heard = HEARD.lock().unwrap_or_else(PoisonError::into_inner);
        let kinds = heard.len();
        let times = heard.entry((id.0, kind(&text))).or_default();
        *times += 1;
        if *times <= TIMES && kinds < KINDS {
            drop(heard);
            // (It also has something to say while a thread goes, which can write no log any more.)
            let _ = std::panic::catch_unwind(|| tracing::warn!("PC renderer: Direct3D's debug layer ({}): {text}", id.0));
        }
    }
    if std::env::var_os("LARP_D3D12_DEBUG").is_some()
        && let Ok(messages) = device.cast::<ID3D12InfoQueue1>()
    {
        let mut kept = 0;
        // SAFETY: a function that is always there.
        let heard = unsafe { messages.RegisterMessageCallback(Some(said), D3D12_MESSAGE_CALLBACK_FLAG_NONE, std::ptr::null_mut(), &mut kept) };
        tracing::info!("PC renderer: Direct3D's debug layer watches{}", if heard.is_ok() { "; what it says stands here" } else { "" });
    }
}

/// `D3D12_ERROR_INVALID_REDIST`: the runtime that the program names is not where it says.
const NO_RUNTIME: i32 = 0x887E_0003_u32 as i32;

fn device_of(card: &IDXGIAdapter1) -> Result<ID3D12Device, String> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a plain creation.
    unsafe { D3D12CreateDevice(card, D3D_FEATURE_LEVEL_12_0, &mut device) }.map_err(|e| {
        let why = err("no Direct3D 12 device")(e.clone());
        // (The program names the runtime it wants: `system::program`.)
        if e.code().0 == NO_RUNTIME { format!("{why} (the folder D3D12 with Microsoft's D3D12Core.dll belongs beside the program)") } else { why }
    })?;
    device.ok_or_else(|| "no Direct3D 12 device".into())
}

/// Makes the device of the first card that can do all it takes. An error says what each card lacks. Call once.
pub(super) fn make() -> Result<(), String> {
    watched();
    let mut refused = Vec::new();
    for (card, said) in cards()? {
        let name = String::from_utf16_lossy(&said.Description).trim_end_matches('\0').to_owned();
        VENDOR.store(said.VendorId, Relaxed);
        if nvidia() {
            driver_profile::ask_for_room();
            if super::only_compiles().is_none() {
                unlock::load();
                streamline::init(said.AdapterLuid);
            }
        }
        let device = match device_of(&card) {
            Ok(device) => device,
            Err(why) => {
                refused.push(format!("{name}: {why}"));
                continue;
            }
        };
        let can = Can::of(&device);
        let lacks = can.lacks();
        if !lacks.is_empty() {
            refused.push(format!("{name} does not have {}", lacks.join(", ")));
            continue;
        }
        hear(&device);
        // (What the game's heaps are made of is opened from here on, before the game has it.)
        crate::system::pieces::open_with(&device)?;
        // (Before anything else is made with the device.)
        let samplers = sampler_places::take(&device)?;
        // SAFETY: plain creations and queries.
        let (graphics, driver) = unsafe {
            // (NVIDIA's frame generation wants to have made it.)
            let graphics: ID3D12CommandQueue = match streamline::device_made(&device) {
                Some(queue) => queue,
                None => device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                    .map_err(err("the queue for graphics"))?,
            };
            (graphics, card.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0) as u64)
        };
        let version: Vec<_> = (0..4).rev().map(|i| (driver >> (16 * i) & 0xffff).to_string()).collect();
        // (One within the processor has the PC's memory, and names a token of its own: 128 MiB for an Arc B390.)
        // SAFETY: a plain query, with the structure it is for.
        let within = unsafe { asked::<D3D12_FEATURE_DATA_ARCHITECTURE>(&device, D3D12_FEATURE_ARCHITECTURE) }.UMA.as_bool();
        let memory = said.DedicatedVideoMemory as u64 + if within { said.SharedSystemMemory as u64 } else { 0 };
        tracing::info!("PC renderer: the card: {name}, {} MiB, driver {}; {can:x?}", memory >> 20, version.join("."));
        let _ = CARD.set(Card { device, graphics, memory, _samplers: samplers });
        return Ok(());
    }
    Err(if refused.is_empty() { "this PC has no graphics card".into() } else { refused.join("; ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_that_is_not_enough_is_told_all_it_lacks() {
        assert_eq!(Can::default().lacks().len(), 7);
        let enough = Can { model: 0x66, binding: 3, tiles: 2, mesh: 10, rays: 11, barriers: true, in_place: true };
        assert_eq!(enough.lacks(), Vec::<&str>::new());
        assert_eq!(Can { rays: 10, in_place: false, ..enough }.lacks().iter().map(|l| &l[..6]).collect::<Vec<_>>(), ["ray tr", "memory"]);
    }

    #[test]
    fn what_is_said_of_many_objects_is_one_kind() {
        let said = |object, slot| kind(&format!("ID3D12Device::CreateView: Resource (0x{object:016X}:'window {object:#x}') in slot {slot} is no 2D texture"));
        assert_eq!(said(0x255_B8B8_5D10_u64, 7), said(0x9, 341_573));
        assert_ne!(said(9, 7), kind("ID3D12Device::CreateView: Resource (0x9:'window 0x9') in slot 7 is no 3D texture"));
    }

    #[test]
    fn the_card_the_tests_draw_with_is_enough() {
        if crate::render::testgpu::Gpu::get().is_none() {
            return;
        }
        let all = cards().unwrap();
        let enough = all.iter().any(|(card, _)| device_of(card).is_ok_and(|device| Can::of(&device).lacks().is_empty()));
        assert!(enough, "{:?}", all.iter().map(|(card, _)| device_of(card).map(|d| Can::of(&d))).collect::<Vec<_>>());
    }
}

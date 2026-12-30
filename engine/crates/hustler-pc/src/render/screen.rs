//! The screen: what the engine shows goes into the buffer its window shows next (`docs/PC_RENDER.md`, "Present").
//!
//! The engine presents its picture and, in most modes, a second one over it: the interface, in a size of its own, its colours multiplied by how
//! much they cover. The console's display lays one over the other. Here a draw does, straight into the swap chain's buffer, when the engine's
//! thread that feeds the queues comes to the present: what drew the pictures is on its way by then, on the same queue, and it is certain which
//! buffer is next.
//!
//! Over both lie the panels of ours that are open ([`crate::panels`]): the draw reads their texels from ordinary memory, as they were painted.
//!
//! The window is the engine's own ([`crate::system`] makes it); [`frames`] counts what it shows, and [`pictures`] of it are for whoever asks.
//!
//! With [`between`] all that happens on a thread of its own, with copies of the pictures and a queue of its own.
use std::any::Any;
use std::collections::BTreeMap;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{BOOL, Interface};

use super::neural::{Picture, Present};
use super::slow::{self, On};
use super::submit::lock;
use super::textures::{Tex, Textures};
use super::{framegen, frames, neural, pictures, reflex, streamline, warp, xefg};
use crate::d3d::err;
use crate::panels::Pane;
use crate::system::{self, window};
use crate::title::get;

pub(super) mod between;

/// Buffers of the window: one is on the screen, one waits for it, one is drawn into.
const BUFFERS: u32 = 3;
/// Presents the card may not be through with. The next one waits.
const IN_THE_AIR: usize = 8;
const CORNER: &[u8] = include_bytes!("../../shaders/screen_corner.dxil");
const TEXEL: &[u8] = include_bytes!("../../shaders/screen_texel.dxil");
/// What the interface by itself is kept in for DLSS: how much it covers takes more than the two bits a window for HDR has.
const INTERFACE: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
const PANE: &[u8] = include_bytes!("../../shaders/screen_pane.dxil");

/// One of the pictures of a present, as the engine describes it. (Each covers the whole screen: it asks for nothing else.)
#[repr(C)]
pub(crate) struct Plane {
    token: u64,
    count: u32,
    resources: *const usize,
    part: [usize; 2],
    colours: u32,
    rest: [u32; 7],
}
const _: () = assert!(size_of::<Plane>() == 72);
/// The colours of a picture for a screen in HDR (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`).
const BRIGHT: u32 = 12;

/// Somebody who wants to have what the window shows.
pub(crate) trait Shots: Send {
    /// `between`: it is not that frame's picture that is shown now, but one between it and the last ([`between`]).
    fn wants(&self, frame: u64, between: bool) -> bool;
    fn take(&self, frame: u64, shot: Shot);
}

/// What the window showed.
pub(crate) struct Shot {
    pub(crate) size: [u32; 2],
    pub(crate) format: DXGI_FORMAT,
    /// From one row to the next.
    pub(crate) pitch: usize,
    pub(crate) rows: Vec<u8>,
    /// As [`Laid::white`].
    pub(crate) white: f32,
}

/// The picture is of one colour all over, or there was none yet.
static BLANK: AtomicBool = AtomicBool::new(true);
/// Every so many frames somebody looks.
const LOOKS: u64 = 8;

/// The game starts, and there is nothing to see. (Once the world was drawn a dark picture is the game's own affair.)
pub(super) fn blank() -> bool {
    BLANK.load(Relaxed) && !frames::world_drawn()
}

/// Whether all texels are the same. (They have four bytes. One of eight never is the same in both halves: such a picture counts as one with something on
/// it.)
fn one_colour(rows: &[u8], pitch: usize, width: usize) -> bool {
    rows.chunks(pitch).all(|row| row[..4 * width].chunks_exact(4).all(|texel| *texel == rows[..4]))
}

pub(crate) struct Screen {
    textures: Arc<Textures>,
    state: Arc<Mutex<State>>,
    /// Shows the pictures, and others between them. Without it they are shown as the engine gives them.
    between: Option<between::Between>,
}

/// What a list needs until it has run.
type Keep = Arc<dyn Any + Send + Sync>;

/// A picture for the window, and how it comes there.
struct Look<'a> {
    under: Part<'a>,
    over: Option<Part<'a>>,
    size: [u32; 2],
    /// The window's.
    format: DXGI_FORMAT,
    keeps: Vec<Keep>,
    /// As [`Shots::wants`].
    frame: u64,
    between: bool,
}

struct State {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    shots: Box<dyn Shots>,
    /// The window for pictures of a size, once there is one.
    window: fn([u32; 2]) -> Option<usize>,
    /// What of ours lies over a picture of a size.
    over: fn([u32; 2]) -> Vec<Arc<Pane>>,
    sheets: Vec<Sheet>,
    pass: Pass,
    air: Air,
    chain: Option<Chain>,
    /// A picture that is looked at for [`BLANK`], and the list that copies it.
    looked: Option<(ID3D12Resource, D3D12_SUBRESOURCE_FOOTPRINT, u64)>,
    /// For DLSS frame generation.
    bare: Option<framegen::Bare>,
    interface: Option<framegen::Bare>,
    /// DLSS 5.
    neural: Option<neural::Neural>,
    warp: warp::Warp,
    /// The window is gone, and the run ends.
    lost: bool,
    shown: u64,
    covered: u64,
    microseconds: u64,
    whys: BTreeMap<String, u64>,
}

impl Screen {
    /// `queue`: the one the engine's graphics lists run on.
    pub(crate) fn new(
        device: &ID3D12Device,
        queue: ID3D12CommandQueue,
        textures: Arc<Textures>,
        shots: Box<dyn Shots>,
        window: fn([u32; 2]) -> Option<usize>,
        over: fn([u32; 2]) -> Vec<Arc<Pane>>,
    ) -> Result<Screen, String> {
        Screen::with(device, queue, textures, shots, window, over, between::on_the_npu())
    }

    /// `opens`: makes what finds the way to pictures in between, if there are to be any.
    fn with(
        device: &ID3D12Device,
        queue: ID3D12CommandQueue,
        textures: Arc<Textures>,
        shots: Box<dyn Shots>,
        window: fn([u32; 2]) -> Option<usize>,
        over: fn([u32; 2]) -> Vec<Arc<Pane>>,
        opens: Option<between::Opens>,
    ) -> Result<Screen, String> {
        let own = match &opens {
            // (The engine's queue has a frame of work waiting at any time. What is shown goes before it.)
            Some(_) => {
                let desc = D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0,
                    ..Default::default()
                };
                // SAFETY: a plain creation.
                unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for what is shown"))?
            }
            None => queue.clone(),
        };
        let state = Arc::new(Mutex::new(State {
            device: device.clone(),
            queue: own,
            shots,
            window,
            over,
            sheets: Vec::new(),
            pass: Pass::new(device)?,
            air: Air::new(device)?,
            chain: None,
            looked: None,
            bare: None,
            interface: None,
            neural: None,
            warp: warp::Warp::default(),
            lost: false,
            shown: 0,
            covered: 0,
            microseconds: 0,
            whys: BTreeMap::new(),
        }));
        let between = opens.map(|opens| between::Between::new(device, queue, state.clone(), opens)).transpose()?;
        Ok(Screen { textures, state, between })
    }

    /// The engine shows a frame of `count` pictures.
    ///
    /// # Safety
    /// So many of them are at `first`, as the engine describes them. What draws them was given to the queue.
    pub(crate) unsafe fn show(&self, count: u32, first: *const Plane) {
        if count == 0 || first.is_null() {
            return;
        }
        // SAFETY: the caller's.
        let planes = unsafe { std::slice::from_raw_parts(first, count as usize) };
        let began = Instant::now();
        if let Some(between) = &self.between {
            let done = pictures_of(&self.textures, planes).and_then(|(under, over)| {
                let keeps = [Some(&under), over.as_ref()].into_iter().flatten().map(|g| g.tex.clone() as Keep).collect();
                between.take(under.size(), &under.part(), over.as_ref().map(Given::part).as_ref(), keeps, xefg::next())
            });
            slow::spent(On::Screen, began.elapsed());
            return match done {
                Ok(()) => frames::shown(),
                Err(why) => lock(&self.state).failed(why),
            };
        }
        let mut s = lock(&self.state);
        if s.lost {
            return;
        }
        let done = s.show(&self.textures, planes);
        s.microseconds += began.elapsed().as_micros() as u64;
        slow::spent(On::Screen, began.elapsed());
        if let Err(why) = done {
            s.failed(why);
        }
    }

    pub(crate) fn line(&self) -> String {
        let s = lock(&self.state);
        let chain = s.chain.as_ref().map_or("no window yet".into(), |c| {
            let white = if c.white > 0.0 { format!(", in HDR with white at {} nits", c.white) } else { String::new() };
            format!("{}x{} of format {}{}{white}", c.size[0], c.size[1], c.format.0, if c.tears { ", not held by the screen's refresh" } else { "" })
        });
        format!(
            "screen: {} frames shown, {} with something laid over the picture ({chain}); {:.1} ms in that; {} lists; not shown: {:?}",
            s.shown,
            s.covered,
            s.microseconds as f64 / 1000.0,
            s.air.all.len(),
            s.whys
        )
    }
}

/// Something was not shown. The log has it once.
fn note(whys: &mut BTreeMap<String, u64>, why: String) {
    if !whys.contains_key(&why) {
        tracing::warn!("PC renderer: not shown: {why}");
    }
    *whys.entry(why).or_default() += 1;
}

/// The formats a window shows, without what they say of how colours are kept: what the display is given is what lies in the texture.
fn shown_as(format: u32) -> Option<DXGI_FORMAT> {
    Some(match format {
        27..=29 => DXGI_FORMAT_R8G8B8A8_UNORM,
        87 | 90 | 91 => DXGI_FORMAT_B8G8R8A8_UNORM,
        23 | 24 => DXGI_FORMAT_R10G10B10A2_UNORM,
        9 | 10 => DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => return None,
    })
}

/// A picture of the engine's that is to be shown.
struct Given {
    tex: Arc<Tex>,
    format: DXGI_FORMAT,
    bright: bool,
}

impl Given {
    fn part(&self) -> Part<'_> {
        Part { texture: &self.tex.resource, format: self.format, bright: self.bright }
    }

    fn size(&self) -> [u32; 2] {
        [self.tex.title.width as u32, self.tex.title.height]
    }
}

/// The picture of a present, and what lies over it.
fn pictures_of(textures: &Textures, planes: &[Plane]) -> Result<(Given, Option<Given>), String> {
    // The picture is the one for a bright screen, if there is one (it comes second then); else the first.
    let under = planes.iter().position(|p| p.colours == BRIGHT).unwrap_or(0);
    let given = |p: &Plane| -> Result<Given, String> {
        if p.count == 0 || p.resources.is_null() {
            return Err("a present without a picture".into());
        }
        // SAFETY: the engine's array of as many resources.
        let object = unsafe { get::<usize>(p.resources as usize) };
        let tex = textures.get(object).ok_or("nothing was drawn into its picture")?;
        let format = shown_as(tex.format).ok_or_else(|| format!("no window shows format {}", tex.format))?;
        Ok(Given { tex, format, bright: p.colours == BRIGHT })
    };
    // (More than one over the picture never comes.)
    let over = planes.iter().enumerate().find(|&(i, _)| i != under).map(|(_, p)| p);
    Ok((given(&planes[under])?, over.map(given).transpose()?))
}

impl State {
    fn show(&mut self, textures: &Textures, planes: &[Plane]) -> Result<(), String> {
        let left = xefg::next();
        let (under, over) = pictures_of(textures, planes)?;
        let look = Look {
            under: under.part(),
            over: over.as_ref().map(Given::part),
            size: under.size(),
            format: under.format,
            keeps: [Some(&under), over.as_ref()].into_iter().flatten().map(|g| g.tex.clone() as Keep).collect(),
            frame: frames::so_far() + 1,
            between: false,
        };
        if let Some(number) = self.draw(look, left, |_, _, _| Ok(()))? {
            self.present(number)?;
            frames::shown();
        }
        Ok(())
    }

    /// Something was not shown.
    fn failed(&mut self, why: String) {
        // (A device that is gone does not come back.)
        // SAFETY: a plain query.
        if unsafe { self.device.GetDeviceRemovedReason() }.is_err() {
            system::lost(&format!("a present: {why}{}", super::crash::told(&self.device)));
        }
        note(&mut self.whys, why);
    }

    /// Draws what the window shows with the next [`Self::present`]. `left`: what Intel's chain wants of the frame. `first` records what has to be done
    /// before, into the list at a place. What [`Self::present`] wants; none: the window is gone.
    fn draw(
        &mut self,
        look: Look,
        mut left: Option<xefg::Input>,
        first: impl FnOnce(&ID3D12Device, &ID3D12GraphicsCommandList7, usize) -> Result<(), String>,
    ) -> Result<Option<u64>, String> {
        let Look { under, over, size, format, keeps, frame, between } = look;
        let window = match &self.chain {
            Some(chain) => chain.window,
            None => {
                let window = (self.window)(size).ok_or("there is no window")?;
                self.chain = Some(Chain::new(&self.device, &self.queue, window, size, format)?);
                window
            }
        };
        if !window::lives(window) {
            self.lost = true;
            system::end("its window is gone");
            return Ok(None);
        }
        let chain = self.chain.as_mut().ok_or("there is no window")?;
        if (chain.size, chain.format) != (size, format) {
            self.air.settle(&self.queue)?;
            chain.change(&self.device, size, format)?;
        }
        let n = self.air.open(&self.device)?;
        let flight = &mut self.air.all[n];
        let list = flight.list.clone();
        // SAFETY: a plain query.
        let turn = unsafe { chain.swap.GetCurrentBackBufferIndex() } as usize;
        let (buffer, view) = &chain.targets[turn];
        let panes = (self.over)(size);
        let number = reflex::present();
        // (Without an interface the picture is as good as one without it.)
        let bare = if framegen::on() && left.is_some() && over.is_some() {
            framegen::Bare::next(&mut self.bare, &self.device, size, format).map_err(|why| note(&mut self.whys, why)).ok()
        } else {
            None
        };
        // (Without it DLSS takes for the interface what differs between the two pictures, and loses thin letters in what it makes.)
        let interface = if bare.is_some() {
            framegen::Bare::next(&mut self.interface, &self.device, size, INTERFACE).map_err(|why| note(&mut self.whys, why)).ok()
        } else {
            None
        };
        // SAFETY: a plain query.
        let done = unsafe { self.air.fence.GetCompletedValue() };
        if let Some((bytes, at, _)) = self.looked.take_if(|(.., until)| *until <= done) {
            BLANK.store(one_colour(&mapped(&bytes)?, at.RowPitch as usize, at.Width as usize), Relaxed);
        }
        first(&self.device, &list, n)?;
        let looks = self.looked.is_none() && frame.is_multiple_of(LOOKS) && !frames::world_drawn();
        // SAFETY: an open list of ours; the buffer, the pictures (kept with the list) and the panels' sheets live until it has run.
        let (looked, read, field) = unsafe {
            let under = Picture { texture: under.texture, size, format: under.format, bright: under.bright, white: chain.white };
            let present = Present { device: &self.device, list: &list, place: n as u32, number: self.air.n + 1, done };
            let over_it = neural::Neural::over(&mut self.neural, &present, IN_THE_AIR as u32, left.as_ref(), &under);
            let (texture, format_of) = over_it.as_ref().map_or((under.texture, under.format), |(t, f)| (t, *f));
            // (As late as can be: right before the list goes to the card.)
            let drawn = warp::Picture { texture, size, format: format_of };
            // (An interface in the picture would be turned with it.)
            let turned = if chain.generator.is_some() || over.is_none() {
                self.warp.aside();
                None
            } else if framegen::on() {
                self.warp.before_streamline(&self.device, &list, drawn, left.as_ref(), &mut flight.keeps).map(|(t, f)| (t, Some(f)))
            } else {
                self.warp.shows(&self.device, &list, drawn, left.as_ref(), &mut flight.keeps).map(|t| (t, None))
            };
            let texture = turned.as_ref().map_or(texture, |(t, _)| t);
            let under = Part { texture, format: format_of, bright: under.bright };
            // (It records into the list, and leaves nothing set as it was.)
            if let Some(generator) = &mut chain.generator {
                generator.tag(&list, left.take(), under.texture, size);
            }
            let sheets: Vec<_> = panes
                .iter()
                .filter_map(|pane| {
                    let sheet = Sheet::of(&mut self.sheets, &self.device, &list, pane, chain.white, self.air.fence.GetCompletedValue());
                    // (The picture is shown without it, then.)
                    sheet.map_err(|why| note(&mut self.whys, format!("a panel: {why}"))).ok().map(|at| (pane, at))
                })
                .collect();
            if let Some((bare, view)) = &bare {
                framegen::Bare::begins(&list, bare);
                self.pass.draw(&self.device, &list, n as u32, *view, size, format, &Laid { under: under.clone(), over: None, white: chain.white, alone: false })?;
                framegen::Bare::ends(&list, bare);
            }
            let mut laid = Laid { under, over, white: chain.white, alone: true };
            if let Some((interface, view)) = &interface {
                framegen::Bare::begins(&list, interface);
                self.pass.draw(&self.device, &list, n as u32, *view, size, INTERFACE, &laid)?;
                for &(pane, at) in &sheets {
                    self.pass.lay(&self.device, &list, INTERFACE, pane, at)?;
                }
                framegen::Bare::ends(&list, interface);
            }
            laid.alone = false;
            barrier(&list, buffer, Use::Shown, Use::Target);
            self.covered += u64::from(laid.over.is_some());
            self.pass.draw(&self.device, &list, n as u32, *view, size, format, &laid)?;
            let looked = if looks {
                barrier(&list, buffer, Use::Target, Use::CopiedFrom);
                let copy = read_back(&self.device, &list, buffer)?;
                barrier(&list, buffer, Use::CopiedFrom, Use::Target);
                Some(copy)
            } else {
                None
            };
            for (pane, at) in sheets {
                // (The picture is shown without it, then.)
                if let Err(why) = self.pass.lay(&self.device, &list, format, pane, at) {
                    note(&mut self.whys, format!("a panel: {why}"));
                }
            }
            let mut now = Use::Target;
            let read = if self.shots.wants(frame, between) {
                barrier(&list, buffer, now, Use::CopiedFrom);
                now = Use::CopiedFrom;
                Some(read_back(&self.device, &list, buffer)?)
            } else {
                None
            };
            barrier(&list, buffer, now, Use::Shown);
            (looked, read, turned.and_then(|(_, field)| field))
        };
        flight.pictures = keeps;
        self.air.fly(n, &self.queue)?;
        self.looked = looked.map(|(bytes, at)| (bytes, at, self.air.n)).or(self.looked.take());
        self.sheets.iter_mut().filter(|s| s.until == u64::MAX).for_each(|s| s.until = self.air.n);
        if let Some((bytes, footprint)) = read {
            self.air.settle(&self.queue)?;
            let shot = Shot { size, format, pitch: footprint.RowPitch as usize, rows: mapped(&bytes)?, white: chain.white };
            self.shots.take(frame, shot);
        }
        framegen::present(number, left.as_ref(), bare.as_ref().map(|(bare, _)| bare), interface.as_ref().map(|(it, _)| it), field.as_ref(), size, BUFFERS);
        Ok(Some(number))
    }

    /// The window shows what was drawn last.
    fn present(&mut self, number: u64) -> Result<(), String> {
        let done = self.chain.as_mut().ok_or("there is no window")?.present();
        streamline::presented();
        reflex::presented(number);
        done?;
        self.shown += 1;
        Ok(())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // (Nothing goes while the card has it. Of a device that is gone nobody has anything.)
        let _ = self.air.settle(&self.queue);
    }
}

/// What a buffer of the window's, or a picture of ours, is used for.
#[derive(Clone, Copy)]
enum Use {
    Shown,
    Target,
    CopiedFrom,
    /// As [`super::layouts`] has it.
    Home,
    /// A program writes it.
    Written,
}

impl Use {
    fn api(self) -> (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS, D3D12_BARRIER_LAYOUT) {
        match self {
            Use::Shown => (D3D12_BARRIER_SYNC_NONE, D3D12_BARRIER_ACCESS_NO_ACCESS, D3D12_BARRIER_LAYOUT_PRESENT),
            Use::Target => (D3D12_BARRIER_SYNC_RENDER_TARGET, D3D12_BARRIER_ACCESS_RENDER_TARGET, D3D12_BARRIER_LAYOUT_RENDER_TARGET),
            Use::CopiedFrom => (D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_ACCESS_COPY_SOURCE, D3D12_BARRIER_LAYOUT_COPY_SOURCE),
            Use::Home => (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_LAYOUT_COMMON),
            Use::Written => (D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS, D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS),
        }
    }
}

/// # Safety
/// An open list; `buffer` lives until it has run.
unsafe fn barrier(list: &ID3D12GraphicsCommandList7, buffer: &ID3D12Resource, from: Use, to: Use) {
    let ((sync, access, layout), (next, wants, then)) = (from.api(), to.api());
    let one = [D3D12_TEXTURE_BARRIER {
        SyncBefore: sync,
        SyncAfter: next,
        AccessBefore: access,
        AccessAfter: wants,
        LayoutBefore: layout,
        LayoutAfter: then,
        // SAFETY: a borrowed pointer the barrier never releases.
        pResource: unsafe { std::mem::transmute_copy(buffer) },
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    }];
    let group = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: one.as_ptr() },
    }];
    // SAFETY: the caller's.
    unsafe { list.Barrier(&group) };
}

/// Records a copy of `buffer`, which is to be copied from, into memory of the processor's.
///
/// # Safety
/// As [`barrier`].
unsafe fn read_back(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    buffer: &ID3D12Resource,
) -> Result<(ID3D12Resource, D3D12_SUBRESOURCE_FOOTPRINT), String> {
    let (mut at, mut bytes) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
    let mut to: Option<ID3D12Resource> = None;
    // SAFETY: questions about a live texture, a plain creation, and a copy of all of it into a buffer made for that.
    unsafe {
        device.GetCopyableFootprints(&buffer.GetDesc(), 0, 1, 0, Some(&mut at), None, None, Some(&mut bytes));
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut to)
            .map_err(err("memory for a picture of the window"))?;
        let to = to.as_ref().ok_or("no memory for a picture of the window")?;
        let place = |r: &ID3D12Resource, kind, what| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(r),
            Type: kind,
            Anonymous: what,
        };
        let from = place(buffer, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 });
        let into = place(to, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: at });
        list.CopyTextureRegion(&into, 0, 0, 0, &from, None);
    }
    Ok((to.ok_or("no memory for a picture of the window")?, at.Footprint))
}

/// What is in memory of the processor's that the card wrote.
fn mapped(from: &ID3D12Resource) -> Result<Vec<u8>, String> {
    let mut p = std::ptr::null_mut();
    // SAFETY: the card is through with it (the caller waited); read within its size.
    unsafe {
        from.Map(0, None, Some(&mut p)).map_err(err("a picture of the window"))?;
        let bytes = std::slice::from_raw_parts(p.cast::<u8>(), from.GetDesc().Width as usize).to_vec();
        from.Unmap(0, None);
        Ok(bytes)
    }
}

// ---------------------------------------------------------------------------
// The panels
// ---------------------------------------------------------------------------

/// Memory of the processor's that the card reads a panel from.
struct Sheet {
    buffer: ID3D12Resource,
    /// The card's own copy, behind a slow cable ([`super::carried`]): there the panel's program, which reads it each frame, held the graphics queue for
    /// 1 to 2 ms. So it goes over once, when it is painted.
    near: Option<ID3D12Resource>,
    /// Where it lies for the processor, and how many words fit.
    at: *mut u32,
    words: usize,
    has: Arc<Pane>,
    /// As [`Laid::white`].
    white: f32,
    /// The present that read it last ([`Air`]); [`u64::MAX`]: the one that is made now.
    until: u64,
}

// SAFETY: `at` is the buffer's own memory, which anybody may write who has the sheet.
unsafe impl Send for Sheet {}

impl Sheet {
    /// What is in front of the texels: where the panel begins, its size, white.
    const HEAD: usize = 5;

    /// Where the card finds `pane`; the card is through with every present up to `done`. A sheet has a panel for as long as that is shown; then
    /// another gets it.
    fn of(all: &mut Vec<Sheet>, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, pane: &Arc<Pane>, white: f32, done: u64) -> Result<u64, String> {
        // (The card reads as many as the size says, whether they are there or not.)
        if pane.texels.len() != pane.size.iter().map(|&n| n as usize).product::<usize>() {
            return Err(format!("{} texels for {:?}", pane.texels.len(), pane.size));
        }
        let i = match all.iter().position(|s| Arc::ptr_eq(&s.has, pane) && s.white == white) {
            Some(i) => i,
            None => {
                let words = Self::HEAD + pane.texels.len();
                let free = all.iter().position(|s| s.until <= done && s.words >= words);
                let i = match free {
                    Some(i) => i,
                    None => {
                        // (One that is too small is of no use any more.)
                        all.retain(|s| s.until > done);
                        all.push(Sheet::new(device, words, pane.clone())?);
                        all.len() - 1
                    }
                };
                // SAFETY: there is room for as many; nobody reads it now.
                unsafe {
                    let head: [u32; Self::HEAD] = [pane.at[0], pane.at[1], pane.size[0], pane.size[1], white.to_bits()];
                    all[i].at.cast::<[u32; Self::HEAD]>().write(head);
                    std::ptr::copy_nonoverlapping(pane.texels.as_ptr(), all[i].at.add(Self::HEAD), pane.texels.len());
                }
                (all[i].has, all[i].white) = (pane.clone(), white);
                if let Some(near) = &all[i].near {
                    let read = D3D12_GLOBAL_BARRIER {
                        SyncBefore: D3D12_BARRIER_SYNC_COPY,
                        SyncAfter: D3D12_BARRIER_SYNC_PIXEL_SHADING,
                        AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
                        AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
                    };
                    // SAFETY: an open list; both are that long, and live until it has run.
                    unsafe {
                        list.CopyBufferRegion(near, 0, &all[i].buffer, 0, 4 * words as u64);
                        list.Barrier(&[D3D12_BARRIER_GROUP {
                            Type: D3D12_BARRIER_TYPE_GLOBAL,
                            NumBarriers: 1,
                            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &raw const read },
                        }]);
                    }
                }
                i
            }
        };
        all[i].until = u64::MAX;
        // SAFETY: a plain question.
        Ok(unsafe { all[i].near.as_ref().unwrap_or(&all[i].buffer).GetGPUVirtualAddress() })
    }

    /// In whole pieces of 2 MiB, so that nothing else lies in one with it. (NVIDIA's driver 621.47 on a card in a box: what shared one was gone for the
    /// panel's program some ten seconds after it was made, an MMU fault that cost the device.)
    fn new(device: &ID3D12Device, words: usize, has: Arc<Pane>) -> Result<Sheet, String> {
        let words = words.next_multiple_of(1 << 19);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 4 * words as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let (mut buffer, mut at): (Option<ID3D12Resource>, _) = (None, std::ptr::null_mut());
        // SAFETY: a plain creation; it stays mapped as long as it lives.
        unsafe {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer)
                .map_err(err("memory for a panel"))?;
            let buffer = buffer.ok_or("no memory for a panel")?;
            buffer.Map(0, Some(&D3D12_RANGE::default()), Some(&mut at)).map_err(err("memory for a panel"))?;
            let near = super::carried::wanted(device).then(|| super::rays::own_buffer(device, 4 * words as u64)).transpose()?;
            Ok(Sheet { buffer, near, at: at.cast(), words, has, white: 0.0, until: 0 })
        }
    }
}

// ---------------------------------------------------------------------------
// The lists
// ---------------------------------------------------------------------------

/// One list, and what it needs until it has run.
struct Flight {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    until: u64,
    pictures: Vec<Keep>,
    keeps: warp::Keeps,
}

/// The present's lists.
struct Air {
    fence: ID3D12Fence,
    n: u64,
    all: Vec<Flight>,
}

impl Air {
    fn new(device: &ID3D12Device) -> Result<Air, String> {
        // SAFETY: a plain creation.
        let fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence for the present"))?;
        Ok(Air { fence, n: 0, all: Vec::new() })
    }

    /// Until the card has come to `n`.
    fn wait(&self, n: u64) -> Result<(), String> {
        // SAFETY: a fence of ours. (Without an event the call itself waits.)
        unsafe {
            if self.fence.GetCompletedValue() < n {
                self.fence.SetEventOnCompletion(n, Default::default()).map_err(err("a present"))?;
            }
        }
        Ok(())
    }

    /// Until the card is through with all, the last present as well: it comes after its list, and has the window's buffer until it is done.
    fn settle(&mut self, queue: &ID3D12CommandQueue) -> Result<(), String> {
        self.n += 1;
        // SAFETY: a fence of ours.
        unsafe { queue.Signal(&self.fence, self.n) }.map_err(err("a present"))?;
        self.wait(self.n)
    }

    /// An open list: its place.
    fn open(&mut self, device: &ID3D12Device) -> Result<usize, String> {
        // SAFETY: a plain query.
        let done = unsafe { self.fence.GetCompletedValue() };
        self.all.iter_mut().filter(|f| f.until <= done).for_each(|f| f.pictures.clear());
        let oldest = (0..self.all.len()).min_by_key(|&i| self.all[i].until);
        let i = match oldest {
            Some(i) if self.all[i].until <= done || self.all.len() >= IN_THE_AIR => i,
            _ => {
                // SAFETY: plain creations. (A new list is open; it is closed so that both kinds begin alike.)
                let (allocator, list) = unsafe {
                    let allocator: ID3D12CommandAllocator =
                        device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(err("memory for the present's list"))?;
                    let list: ID3D12GraphicsCommandList =
                        device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).map_err(err("the present's list"))?;
                    list.Close().map_err(err("the present's list"))?;
                    (allocator, list.cast::<ID3D12GraphicsCommandList7>().map_err(err("a list that knows barriers"))?)
                };
                self.all.push(Flight { allocator, list, until: 0, pictures: Vec::new(), keeps: Vec::new() });
                self.all.len() - 1
            }
        };
        self.wait(self.all[i].until)?;
        let f = &mut self.all[i];
        f.pictures.clear();
        f.keeps.clear();
        // SAFETY: the card is through with both.
        unsafe {
            f.allocator.Reset().map_err(err("the present's list again"))?;
            f.list.Reset(&f.allocator, None).map_err(err("the present's list again"))?;
        }
        Ok(i)
    }

    /// The list at `i` goes to the card.
    fn fly(&mut self, i: usize, queue: &ID3D12CommandQueue) -> Result<(), String> {
        let f = &mut self.all[i];
        self.n += 1;
        f.until = self.n;
        // SAFETY: a list of ours, closed here; what it uses is kept with it.
        unsafe {
            f.list.Close().map_err(err("the present's list closes"))?;
            queue.ExecuteCommandLists(&[Some(f.list.cast().map_err(err("the present's list"))?)]);
            queue.Signal(&self.fence, self.n).map_err(err("a present"))
        }
    }
}

// ---------------------------------------------------------------------------
// The window's buffers
// ---------------------------------------------------------------------------

struct Chain {
    swap: IDXGISwapChain3,
    window: usize,
    size: [u32; 2],
    format: DXGI_FORMAT,
    /// A present need not wait for the screen's refresh (one of variable refresh follows it).
    tears: bool,
    views: ID3D12DescriptorHeap,
    targets: Vec<(ID3D12Resource, D3D12_CPU_DESCRIPTOR_HANDLE)>,
    /// As [`Laid::white`].
    white: f32,
    /// The chain is Intel's, which shows more pictures than are presented.
    generator: Option<xefg::Generator>,
}

impl Chain {
    fn new(device: &ID3D12Device, queue: &ID3D12CommandQueue, window: usize, size: [u32; 2], format: DXGI_FORMAT) -> Result<Chain, String> {
        let hwnd = HWND(window as *mut _);
        // SAFETY: plain creations for a window of this process.
        let mut chain = unsafe {
            let factory: IDXGIFactory5 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(err("a window's buffers"))?;
            let mut can = BOOL(0);
            let asked = factory.CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, (&raw mut can).cast(), size_of::<BOOL>() as u32);
            let tears = asked.is_ok() && can.as_bool() && !on("LARP_NO_TEARING");
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size[0],
                Height: size[1],
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: BUFFERS,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: flags(tears).0 as u32,
                ..Default::default()
            };
            // (With DLSS frame generation the buffers are Streamline's proxy.)
            let through = || {
                let (proxy, on) = streamline::swap_chain_factory(&factory)?;
                let made = proxy.CreateSwapChainForHwnd(&on, hwnd, &desc, None, None).and_then(|swap| swap.cast::<IDXGISwapChain3>());
                streamline::swap_chain_made(made.is_ok(), made.as_ref().err());
                made.ok()
            };
            let intels = xefg::chain(&factory, device, queue, hwnd, &desc).map(|(swap, generator)| (swap, Some(generator)));
            let (swap, generator) = match intels.or_else(|| Some((through()?, None))) {
                Some(made) => made,
                None => {
                    let swap = factory.CreateSwapChainForHwnd(queue, hwnd, &desc, None, None).map_err(err("a window's buffers"))?;
                    (swap.cast::<IDXGISwapChain3>().map_err(err("a window's buffers"))?, None)
                }
            };
            // (Alt+Enter is the window's own affair: what DXGI makes of it shows nothing of a chain like this.)
            if let Err(e) = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER) {
                tracing::warn!("PC renderer: DXGI still handles Alt+Enter: {e}");
            }
            let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: BUFFERS, ..Default::default() };
            let views = device.CreateDescriptorHeap(&desc).map_err(err("views of a window's buffers"))?;
            Chain { swap, window, size, format, tears, views, targets: Vec::new(), white: 0.0, generator }
        };
        chain.take(device)?;
        window::shows(size);
        tracing::info!(
            "PC renderer: the window shows {}x{} of format {}{}",
            size[0],
            size[1],
            format.0,
            if chain.past_refresh() { ", not held by the screen's refresh" } else { "" }
        );
        Ok(chain)
    }

    /// The buffers as they are now.
    fn take(&mut self, device: &ID3D12Device) -> Result<(), String> {
        // SAFETY: views of live buffers in a heap that has room for them.
        unsafe {
            let first = self.views.GetCPUDescriptorHandleForHeapStart().ptr;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            for i in 0..BUFFERS {
                let buffer: ID3D12Resource = self.swap.GetBuffer(i).map_err(err("a window's buffer"))?;
                let view = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first + step * i as usize };
                let desc = D3D12_RENDER_TARGET_VIEW_DESC { Format: self.format, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                device.CreateRenderTargetView(&buffer, Some(&desc), view);
                self.targets.push((buffer, view));
            }
        }
        Ok(())
    }

    /// The engine's picture has another size or format. (The card is through with every present.)
    fn change(&mut self, device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> Result<(), String> {
        streamline::resizing();
        self.targets.clear();
        // (It has no size before it has all its buffers: if one cannot be had, the next present asks again.)
        self.size = [0; 2];
        // SAFETY: nobody has a buffer any more.
        unsafe { self.swap.ResizeBuffers(BUFFERS, size[0], size[1], format, flags(self.tears)) }.map_err(err("a window's buffers in another size"))?;
        self.format = format;
        self.take(device)?;
        self.size = size;
        window::shows(size);
        tracing::info!("PC renderer: the window shows {}x{} of format {} now", size[0], size[1], format.0);
        Ok(())
    }

    /// Whether a present goes past the screen's refresh. Pictures larger than the screen the window is on now are left to the desktop, which makes them
    /// smaller.
    fn past_refresh(&self) -> bool {
        self.tears && !window::larger_than_screen(self.size)
    }

    fn present(&mut self) -> Result<(), String> {
        let (interval, how) = match (wants_refresh(), self.past_refresh()) {
            (true, _) => (1, DXGI_PRESENT(0)),
            (false, true) => (0, DXGI_PRESENT_ALLOW_TEARING),
            (false, false) => (0, DXGI_PRESENT(0)),
        };
        // SAFETY: the window's own buffers, which nothing draws into now but what was sent.
        let present = || unsafe { self.swap.Present(interval, how) };
        let done = match &mut self.generator {
            Some(generator) => generator.present(present),
            None => present(),
        };
        done.ok().map_err(err("a present"))
    }
}

fn on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
}

/// Every present waits for the screen's refresh (`LARP_VSYNC=1`).
fn wants_refresh() -> bool {
    static WANTS: OnceLock<bool> = OnceLock::new();
    *WANTS.get_or_init(|| on("LARP_VSYNC"))
}

fn flags(tears: bool) -> DXGI_SWAP_CHAIN_FLAG {
    if tears { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING } else { DXGI_SWAP_CHAIN_FLAG(0) }
}

// ---------------------------------------------------------------------------
// The draw
// ---------------------------------------------------------------------------

/// A picture of the engine's.
#[derive(Clone)]
struct Part<'a> {
    texture: &'a ID3D12Resource,
    format: DXGI_FORMAT,
    /// It is made for a screen in HDR.
    bright: bool,
}

/// What the window is to show.
struct Laid<'a> {
    /// As large as the window's buffer.
    under: Part<'a>,
    over: Option<Part<'a>>,
    /// On a screen in HDR: how bright white is that nobody made for it (nits). 0: the screen is none.
    white: f32,
    /// Only what lies over it is drawn, with how much it covers.
    alone: bool,
}

struct Pass {
    signature: ID3D12RootSignature,
    /// Two views for each list.
    views: ID3D12DescriptorHeap,
    /// What a list's draws are told, the picture alone, both, the interface alone: 256 bytes each, and where they lie for the processor. (In memory, for root
    /// constants may be stale: [`super::card::stale_constants`].)
    told: (ID3D12Resource, usize),
    /// The pipelines for each format of a window: for the pictures, for a panel (true).
    made: Vec<((DXGI_FORMAT, bool), ID3D12PipelineState)>,
}

/// For programs that find their views themselves, with a sampler that stretches.
fn signature(device: &ID3D12Device, parameters: &[D3D12_ROOT_PARAMETER1], seen_by: D3D12_SHADER_VISIBILITY) -> Result<ID3D12RootSignature, String> {
    let stretch = [D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MaxLOD: D3D12_FLOAT32_MAX,
        ShaderVisibility: seen_by,
        ..Default::default()
    }];
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: parameters.len() as u32,
                pParameters: parameters.as_ptr(),
                NumStaticSamplers: 1,
                pStaticSamplers: stretch.as_ptr(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
            },
        },
    };
    // SAFETY: descriptions that live for the calls.
    unsafe {
        let mut blob = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).map_err(err("the present's root signature"))?;
        let blob = blob.ok_or("no root signature for the present")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes).map_err(err("the present's root signature"))
    }
}

impl Pass {
    fn new(device: &ID3D12Device) -> Result<Pass, String> {
        let parameters = [
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
                Anonymous: D3D12_ROOT_PARAMETER1_0 { Descriptor: D3D12_ROOT_DESCRIPTOR1::default() },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
            // A panel's texels.
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                Anonymous: D3D12_ROOT_PARAMETER1_0 { Descriptor: D3D12_ROOT_DESCRIPTOR1::default() },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let signature = signature(device, &parameters, D3D12_SHADER_VISIBILITY_PIXEL)?;
        // SAFETY: a description that lives for the call.
        unsafe {
            let heap = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2 * IN_THE_AIR as u32,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            };
            Ok(Pass {
                signature,
                views: device.CreateDescriptorHeap(&heap).map_err(err("views for the present"))?,
                told: super::carried::mapped(device, D3D12_HEAP_TYPE_UPLOAD, 3 * 256 * IN_THE_AIR as u64)?,
                made: Vec::new(),
            })
        }
    }

    fn pipeline(&mut self, device: &ID3D12Device, format: DXGI_FORMAT, pane: bool) -> Result<ID3D12PipelineState, String> {
        if let Some((_, p)) = self.made.iter().find(|(of, _)| *of == (format, pane)) {
            return Ok(p.clone());
        }
        let code = |c: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: c.as_ptr().cast(), BytecodeLength: c.len() };
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(self.signature.clone())),
            VS: code(CORNER),
            PS: code(if pane { PANE } else { TEXEL }),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default() },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RTVFormats[0] = format;
        let blend = &mut desc.BlendState.RenderTarget[0];
        blend.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        if pane {
            // (Its colours are multiplied by how much it covers.)
            blend.BlendEnable = true.into();
            (blend.SrcBlend, blend.DestBlend, blend.BlendOp) = (D3D12_BLEND_ONE, D3D12_BLEND_INV_SRC_ALPHA, D3D12_BLEND_OP_ADD);
            (blend.SrcBlendAlpha, blend.DestBlendAlpha, blend.BlendOpAlpha) = (D3D12_BLEND_ONE, D3D12_BLEND_INV_SRC_ALPHA, D3D12_BLEND_OP_ADD);
        }
        // SAFETY: a description that lives for the call, with programs of ours.
        let made = unsafe { device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc) };
        // SAFETY: the reference it took above, once.
        unsafe { ManuallyDrop::drop(&mut desc.pRootSignature) };
        let made = made.map_err(err("the present's pipeline"))?;
        self.made.push(((format, pane), made.clone()));
        Ok(made)
    }

    /// Lays a panel over what [`Self::draw`] has drawn; its [`Sheet`] is at `sheet` for the card.
    ///
    /// # Safety
    /// The list [`Self::draw`] was called with last, still open; the sheet lives until it has run.
    unsafe fn lay(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        format: DXGI_FORMAT,
        pane: &Pane,
        sheet: u64,
    ) -> Result<(), String> {
        let pipeline = self.pipeline(device, format, true)?;
        let ([x, y], [width, height]) = (pane.at, pane.size);
        let room = RECT { left: x as i32, top: y as i32, right: (x + width) as i32, bottom: (y + height) as i32 };
        // SAFETY: the caller's.
        unsafe {
            list.SetPipelineState(&pipeline);
            list.SetGraphicsRootShaderResourceView(1, sheet);
            list.RSSetScissorRects(&[room]);
            list.DrawInstanced(3, 1, 0, 0);
        }
        Ok(())
    }

    /// Draws it into `target`, a buffer of `size` and `format`. `n`: the list's place.
    ///
    /// # Safety
    /// An open list; the pictures lie as the renderer leaves them (`layouts.rs`), and live until it has run.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw(
        &mut self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList7,
        n: u32,
        target: D3D12_CPU_DESCRIPTOR_HANDLE,
        size: [u32; 2],
        format: DXGI_FORMAT,
        laid: &Laid,
    ) -> Result<(), String> {
        const COVERED: u32 = 1;
        const UNDER_IS_PLAIN: u32 = 2;
        const OVER_IS_PLAIN: u32 = 4;
        const ALONE: u32 = 8;
        let pipeline = self.pipeline(device, format, false)?;
        let slot = 2 * (n % IN_THE_AIR as u32);
        // SAFETY: the caller's; the slots are this list's alone.
        unsafe {
            let first = self.views.GetCPUDescriptorHandleForHeapStart().ptr;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            for (i, part) in [Some(&laid.under), laid.over.as_ref()].into_iter().enumerate() {
                let Some(part) = part else { continue };
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: part.format,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
                };
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first + step * (slot as usize + i) };
                device.CreateShaderResourceView(part.texture, Some(&desc), at);
            }
            let bright = laid.white > 0.0;
            let mut what = 0;
            if bright && !laid.under.bright {
                what |= UNDER_IS_PLAIN;
            }
            if let Some(over) = &laid.over {
                what |= COVERED | if bright && !over.bright { OVER_IS_PLAIN } else { 0 } | if laid.alone { ALONE } else { 0 };
            }
            let constants = [slot, slot + 1, what, laid.white.to_bits(), (size[0] as f32).to_bits(), (size[1] as f32).to_bits()];
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetGraphicsRootSignature(&self.signature);
            list.SetPipelineState(&pipeline);
            let at = 256 * (3 * (n as usize % IN_THE_AIR) + usize::from(laid.over.is_some()) + usize::from(laid.alone));
            ((self.told.1 + at) as *mut [u32; 6]).write(constants);
            list.SetGraphicsRootConstantBufferView(0, self.told.0.GetGPUVirtualAddress() + at as u64);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: size[0] as f32, Height: size[1] as f32, MaxDepth: 1.0, ..Default::default() }]);
            list.RSSetScissorRects(&[RECT { right: size[0] as i32, bottom: size[1] as i32, ..Default::default() }]);
            list.OMSetRenderTargets(1, Some(&target), false, None);
            list.DrawInstanced(3, 1, 0, 0);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Pictures of the window for the test scenes
// ---------------------------------------------------------------------------

/// For whoever asked for one ([`pictures`]).
pub(super) struct Asked;

impl Shots for Asked {
    fn wants(&self, frame: u64, between: bool) -> bool {
        !between && pictures::wanted(frame)
    }

    fn take(&self, frame: u64, shot: Shot) {
        let [width, height] = shot.size.map(|n| n as usize);
        let order = if shot.format == DXGI_FORMAT_B8G8R8A8_UNORM { [2, 1, 0] } else { [0, 1, 2] };
        let texels = plain(&shot).map(|rows| {
            let rows = rows.chunks(shot.pitch).take(height).flat_map(|row| row[..4 * width].chunks_exact(4));
            rows.flat_map(|t| order.map(|c| t[c])).collect()
        });
        let why = || format!("a picture of format {} is not written down", shot.format.0);
        pictures::give(frame, texels.map(|texels| (shot.size, texels)).ok_or_else(why));
    }
}

/// The picture with eight bits a colour, as an ordinary screen would show it.
fn plain(shot: &Shot) -> Option<Vec<u8>> {
    match shot.format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM => Some(shot.rows.clone()),
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let word = |w: &[u8]| {
                let w = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                let c = [w & 1023, w >> 10 & 1023, w >> 20 & 1023].map(|c| f64::from(c) / 1023.0);
                let [r, g, b] = if shot.white > 0.0 { dimmed(c, f64::from(shot.white)) } else { c }.map(|c| (c * 255.0).round() as u8);
                [r, g, b, 255]
            };
            Some(shot.rows.chunks_exact(4).flat_map(word).collect())
        }
        _ => None,
    }
}

/// A colour for a screen in HDR as an ordinary one shows it, where white is `white` nits: brighter ones are white.
fn dimmed(c: [f64; 3], white: f64) -> [f64; 3] {
    let nits = c.map(|c| {
        let p = c.powf(1.0 / 78.84375);
        10000.0 * ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
    });
    // BT.2020 to BT.709.
    const NARROW: [[f64; 3]; 3] = [[1.6604910, -0.5876411, -0.0728499], [-0.1245505, 1.1328999, -0.0083494], [-0.0181508, -0.1005789, 1.1187297]];
    NARROW.map(|row| (row.iter().zip(nits).map(|(m, n)| m * n).sum::<f64>() / white).clamp(0.0, 1.0).powf(1.0 / 2.2))
}

#[cfg(test)]
#[path = "screen_tests.rs"]
mod tests;

//! DLSS 5, which NVIDIA calls neural rendering: a model of theirs goes over the finished picture, which gets new light and finer surfaces. (`neural_rendering`
//! in the settings.) It runs at the present, before the interface is laid over the picture, so that stays as the engine drew it; and before other pictures
//! are generated, so those are made from what the model gave.
//!
//! What it is shown beside the picture is the frame's depth and motion, which [`super::xefg`] keeps from the upscaler's call. A present without those (a
//! menu, a film) is shown as it is. The colours are the shader's affair (`shaders/neural.hlsl`).
//!
//! The model (`nvngx_dlssnr.dll`) is not part of this program: NVIDIA's core looks for it where DLSS lies ([`super::dlss::folder`]) and says itself whether
//! this card and driver can run it. shortcut: only through that core, which offers it on GeForce RTX 50; larp-dilih has a second way for older cards.
//!
//! Ported from larp-dilih (`crates/larp-gpu/src/dlss/nr.rs`): bangforyourbuck-sudo, somacoder, Git-Uzair, morphberry, Giuseppe Barchetta (HDR), Jx275
//! (working sizes) and amazedturnip (tuning, several passes); GPL-3.0. Feature 18 is not in NVIDIA's public headers: its names come from those works.
use std::ffi::{CStr, c_void};
use std::mem::ManuallyDrop;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::dlss::{self, Map, Ngx, Params, succeeded};
use super::framegen::{texture, turn};
use super::xefg::Input;
use crate::d3d::err;

const FEATURE: i32 = 18;
const SHOW: &[u8] = include_bytes!("../../shaders/neural_show.dxil");
const TAKE: &[u8] = include_bytes!("../../shaders/neural_take.dxil");
/// What the model takes and gives.
const PROXY: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
/// The views of a present: four for each of the two passes.
const VIEWS: u32 = 8;
const HOME: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COMMON;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITTEN: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
/// The player goes past values on the way to one: a model is made for one that stays this long.
const STAYS: Duration = Duration::from_millis(250);
/// So many pictures refused in a row, and it is not asked any more.
const ENOUGH: u32 = 8;

/// What the player wants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Asked {
    pub(crate) on: bool,
    /// The model's working size, as a part of the picture's width and height.
    pub(crate) scale: f32,
    /// So many models, each over what the one before gave.
    pub(crate) passes: u32,
    /// 0 NVIDIA's own, 1 natural, 2 as in the cinema.
    pub(crate) style: u32,
    pub(crate) strength: f32,
    pub(crate) detail: f32,
    pub(crate) tone: f32,
    /// Below 0: the model's own affair.
    pub(crate) skin: f32,
    pub(crate) mask: bool,
    /// 0: the driver chooses the model.
    pub(crate) preset: u32,
}

static ASKED: Mutex<Asked> =
    Mutex::new(Asked { on: false, scale: 1.0, passes: 1, style: 1, strength: 1.0, detail: 1.0, tone: 0.0, skin: -1.0, mask: true, preset: 0 });

fn asked() -> MutexGuard<'static, Asked> {
    ASKED.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn ask(change: impl FnOnce(&mut Asked)) {
    change(&mut asked());
}

/// Whether frames are to keep what the model is shown beside the picture.
pub(super) fn on() -> bool {
    asked().on && dlss::there()
}

/// What a model and its textures are made for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct For {
    size: [u32; 2],
    work: [u32; 2],
    format: DXGI_FORMAT,
    passes: u32,
    preset: u32,
    detail: f32,
}

/// The size the model works in: even, and no side below 64.
fn work([w, h]: [u32; 2], scale: f32) -> [u32; 2] {
    let side = |v: u32| if scale >= 1.0 { v } else { ((v as f32 * scale).round() as u32 & !1).clamp(64.min(v), v) };
    [side(w), side(h)]
}

/// In what the answer is kept for a picture of this format: something a shader may write.
fn kept_as(format: DXGI_FORMAT, bright: bool) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM if !bright => Some(DXGI_FORMAT_R8G8B8A8_UNORM),
        DXGI_FORMAT_R10G10B10A2_UNORM => Some(format),
        _ => None,
    }
}

/// One of NVIDIA's.
struct Model {
    handle: *mut c_void,
    params: *mut Params,
}

// SAFETY: the core's functions may be called on any thread, by one at a time: whoever has [`dlss::state`].
unsafe impl Send for Model {}

impl Drop for Model {
    fn drop(&mut self) {
        if let Ok(ngx) = dlss::core() {
            let _one = dlss::state();
            // SAFETY: the core's own, which the card is through with.
            unsafe {
                if !self.handle.is_null() {
                    (ngx.release)(self.handle);
                }
                (ngx.destroy)(self.params);
            }
        }
    }
}

struct Kit {
    of: For,
    proxy: ID3D12Resource,
    /// What the models give. (With several each reads what the one before wrote.)
    answers: Vec<ID3D12Resource>,
    result: ID3D12Resource,
    models: Vec<Model>,
    /// So many are to be made. (Fewer than were asked for, if the card has no room.)
    passes: usize,
    /// The present that made the last of them.
    made: u64,
    /// What it remembers is not of the picture before.
    anew: bool,
}

pub(super) struct Neural {
    signature: ID3D12RootSignature,
    show: ID3D12PipelineState,
    take: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    lists: u32,
    kit: Option<Kit>,
    /// Those the card may still use, until this present is through.
    old: Vec<(u64, Kit)>,
    /// Something else is wanted, since then.
    wants: Option<(For, Instant)>,
    failed: u32,
    made: u64,
}

/// The present that asks: its list, the place of that among `lists`, its number, and up to which the card is through.
pub(super) struct Present<'a> {
    pub(super) device: &'a ID3D12Device,
    pub(super) list: &'a ID3D12GraphicsCommandList7,
    pub(super) place: u32,
    pub(super) number: u64,
    pub(super) done: u64,
}

/// The engine's picture: its format, whether it is made for a screen in HDR, and how bright white is there (nits).
pub(super) struct Picture<'a> {
    pub(super) texture: &'a ID3D12Resource,
    pub(super) size: [u32; 2],
    pub(super) format: DXGI_FORMAT,
    pub(super) bright: bool,
    pub(super) white: f32,
}

impl Neural {
    fn new(device: &ID3D12Device, lists: u32) -> Result<Neural, String> {
        can()?;
        let parameter = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS { Num32BitValues: 11, ..Default::default() } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let stretch = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MaxLOD: D3D12_FLOAT32_MAX,
            ..Default::default()
        };
        let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                    NumParameters: 1,
                    pParameters: &parameter,
                    NumStaticSamplers: 1,
                    pStaticSamplers: &stretch,
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
                },
            },
        };
        // SAFETY: descriptions that live for the calls, with programs of ours.
        unsafe {
            let mut blob = None;
            D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).map_err(err("its root signature"))?;
            let blob = blob.ok_or("no root signature")?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let signature: ID3D12RootSignature = device.CreateRootSignature(0, bytes).map_err(err("its root signature"))?;
            let pipeline = |code: &[u8]| {
                let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: ManuallyDrop::new(Some(signature.clone())),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                };
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc).map_err(err("its pipeline"));
                ManuallyDrop::drop(&mut desc.pRootSignature);
                made
            };
            let heap = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: VIEWS * lists,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            };
            Ok(Neural {
                show: pipeline(SHOW)?,
                take: pipeline(TAKE)?,
                views: device.CreateDescriptorHeap(&heap).map_err(err("its views"))?,
                signature,
                lists,
                kit: None,
                old: Vec::new(),
                wants: None,
                failed: 0,
                made: 0,
            })
        }
    }

    /// Records the model over the picture. What it gave and its format, if there is something: a texture that lies as the engine's pictures do.
    ///
    /// # Safety
    /// An open list; the picture and what the frame left live until it has run. It sets the list's heaps, root signature and pipeline.
    pub(super) unsafe fn over(there: &mut Option<Neural>, p: &Present, lists: u32, input: Option<&Input>, picture: &Picture) -> Option<(ID3D12Resource, DXGI_FORMAT)> {
        let asked = *asked();
        if !(asked.on && dlss::there()) {
            // (What it has goes when the card is through with all of it.)
            if let Some(n) = there {
                n.gives_up(p.number);
                n.old.retain(|(until, _)| *until > p.done);
                if n.old.is_empty() {
                    *there = None;
                    tracing::info!("DLSS 5: off");
                }
            }
            return None;
        }
        if there.is_none() {
            match Neural::new(p.device, lists) {
                Ok(n) => *there = Some(n),
                Err(why) => {
                    refused(&why);
                    return None;
                }
            }
        }
        let n = there.as_mut()?;
        n.old.retain(|(until, _)| *until > p.done);
        // SAFETY: the caller's.
        match unsafe { n.record(p, &asked, input, picture) } {
            Ok(Some(made)) => {
                n.failed = 0;
                if n.made == 0 {
                    tracing::info!("DLSS 5: the first picture, {asked:?}");
                }
                n.made += 1;
                Some(made)
            }
            Ok(None) => {
                n.kit.iter_mut().for_each(|k| k.anew = true);
                None
            }
            Err(why) => {
                n.kit.iter_mut().for_each(|k| k.anew = true);
                n.failed += 1;
                if n.failed >= ENOUGH || n.kit.as_ref().is_none_or(|k| k.models.is_empty()) {
                    refused(&why);
                } else if n.failed == 1 {
                    tracing::warn!("DLSS 5: {why}");
                }
                None
            }
        }
    }

    fn gives_up(&mut self, until: u64) {
        self.old.extend(self.kit.take().map(|k| (until, k)));
    }

    /// # Safety
    /// As [`Self::over`].
    unsafe fn record(&mut self, p: &Present, asked: &Asked, input: Option<&Input>, picture: &Picture) -> Result<Option<(ID3D12Resource, DXGI_FORMAT)>, String> {
        let Some(input) = input else { return Ok(None) };
        let Some(format) = kept_as(picture.format, picture.bright) else { return Ok(None) };
        let of = For { size: picture.size, work: work(picture.size, asked.scale), format, passes: asked.passes, preset: asked.preset, detail: asked.detail };
        if self.kit.as_ref().is_none_or(|k| k.of != of) {
            let since = match self.wants {
                Some((wanted, since)) if wanted == of => since,
                _ => self.wants.insert((of, Instant::now())).1,
            };
            // (What there is goes on meanwhile, if it fits the picture.)
            if self.kit.is_none() || since.elapsed() >= STAYS || self.kit.as_ref().is_some_and(|k| (k.of.size, k.of.format) != (of.size, of.format)) {
                self.gives_up(p.number);
                // (Two of them at a time may be more than the card has.)
                if !self.old.is_empty() {
                    return Ok(None);
                }
                self.kit = Some(Kit::new(p.device, of)?);
                self.wants = None;
            }
        }
        let Some(kit) = &mut self.kit else { return Ok(None) };
        if kit.made > p.done {
            return Ok(None);
        }
        if kit.models.len() < kit.passes {
            // SAFETY: the caller's.
            match unsafe { make(p.list, &kit.of, asked) } {
                Ok(model) => kit.models.push(model),
                Err(why) if kit.models.is_empty() => return Err(why),
                Err(why) => {
                    tracing::warn!("DLSS 5: only {} of {} passes: {why}", kit.models.len(), kit.passes);
                    kit.passes = kit.models.len();
                }
            }
            (kit.made, kit.anew) = (p.number, true);
            if kit.models.len() == kit.passes {
                tracing::info!("DLSS 5 begins: {:?}, {} passes", kit.of, kit.passes);
            }
            return Ok(None);
        }
        let Some(kit) = &self.kit else { return Ok(None) };
        let ngx = dlss::core()?;
        let slot = VIEWS * (p.place % self.lists);
        let white = if picture.white > 0.0 { picture.white } else { 200.0 };
        let constants = |first: u32, part: f32| {
            let ([w, h], [a, b]) = (kit.of.size, kit.of.work);
            [first, first + 1, first + 2, first + 3, w, h, a, b, picture.bright.into(), white.to_bits(), part.to_bits()]
        };
        let anew = input.reset || kit.anew;
        // SAFETY: the caller's; the views are this list's alone; our textures are at home before and after.
        unsafe {
            let begin = |first: u32, pipeline: &ID3D12PipelineState, over: [u32; 2]| {
                p.list.SetDescriptorHeaps(&[Some(self.views.clone())]);
                p.list.SetComputeRootSignature(&self.signature);
                p.list.SetPipelineState(pipeline);
                p.list.SetComputeRoot32BitConstants(0, 11, constants(first, asked.strength).as_ptr().cast(), 0);
                p.list.Dispatch(over[0].div_ceil(8), over[1].div_ceil(8), 1);
            };
            self.reads(p.device, slot, picture.texture, picture.format);
            self.writes(p.device, slot + 3, &kit.proxy, PROXY);
            turn(p.list, &kit.proxy, HOME, WRITTEN);
            begin(slot, &self.show, kit.of.work);
            turn(p.list, &kit.proxy, WRITTEN, READ);
            let mut from = &kit.proxy;
            let mut done = Ok(());
            for (i, model) in kit.models.iter().enumerate() {
                let into = &kit.answers[i % kit.answers.len()];
                turn(p.list, into, HOME, WRITTEN);
                done = done.and_then(|()| model.goes(ngx, p.list, from, into, input, &kit.of, asked, anew));
                turn(p.list, into, WRITTEN, READ);
                // (The first one's is read again at the end.)
                if i > 0 {
                    turn(p.list, from, READ, HOME);
                }
                from = into;
            }
            if done.is_ok() {
                self.reads(p.device, slot + 4, picture.texture, picture.format);
                self.reads(p.device, slot + 5, &kit.proxy, PROXY);
                self.reads(p.device, slot + 6, from, PROXY);
                self.writes(p.device, slot + 7, &kit.result, format);
                turn(p.list, &kit.result, HOME, WRITTEN);
                begin(slot + 4, &self.take, kit.of.size);
                turn(p.list, &kit.result, WRITTEN, HOME);
            }
            turn(p.list, from, READ, HOME);
            turn(p.list, &kit.proxy, READ, HOME);
            done?;
        }
        let result = kit.result.clone();
        self.kit.iter_mut().for_each(|k| k.anew = false);
        Ok(Some((result, format)))
    }

    fn at(&self, device: &ID3D12Device, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        // SAFETY: plain questions.
        unsafe {
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.views.GetCPUDescriptorHandleForHeapStart().ptr + (step * slot) as usize }
        }
    }

    /// # Safety
    /// No list the card has uses the view; the texture has such a format.
    unsafe fn reads(&self, device: &ID3D12Device, slot: u32, texture: &ID3D12Resource, format: DXGI_FORMAT) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
        };
        // SAFETY: the caller's.
        unsafe { device.CreateShaderResourceView(texture, Some(&desc), self.at(device, slot)) };
    }

    /// # Safety
    /// As [`Self::reads`].
    unsafe fn writes(&self, device: &ID3D12Device, slot: u32, texture: &ID3D12Resource, format: DXGI_FORMAT) {
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: format, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
        // SAFETY: the caller's.
        unsafe { device.CreateUnorderedAccessView(texture, None, Some(&desc), self.at(device, slot)) };
    }
}

/// It does not work here: it is off until the player asks anew.
fn refused(why: &str) {
    tracing::warn!("DLSS 5 stays off: {why}");
    asked().on = false;
}

impl Kit {
    fn new(device: &ID3D12Device, of: For) -> Result<Kit, String> {
        let pixels = |[w, h]: [u32; 2]| u64::from(w) * u64::from(h);
        let made = |[width, height]: [u32; 2], format| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: width.into(),
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            texture(device, &desc, HOME)
        };
        let [used, room] = super::card::memory_used().ok_or("nobody knows how much memory the card has left")?;
        let needs = pixels(of.size) * 4 + pixels(of.work) * 8;
        if used + needs > room {
            return Err(format!("the card has no {} MiB left", needs >> 20));
        }
        // (Each more is another model's memory, measured in larp-dilih: 260 MiB, and 160 for a picture of 2560x1440. With 8 GB there is never room.)
        let each = (260 << 20) + (160 << 20) * pixels(of.work) / (2560 * 1440);
        let more = room.saturating_sub(used + needs + (256 << 20)) / each;
        let passes = if room <= 8 << 30 { 1 } else { u64::from(of.passes).clamp(1, 1 + more) } as usize;
        if passes < of.passes as usize {
            tracing::warn!("DLSS 5: {passes} of {} passes, for the card has no room for more", of.passes);
        }
        let answers = (0..passes.min(2)).map(|_| made(of.work, PROXY)).collect::<Result<_, _>>()?;
        Ok(Kit { of, proxy: made(of.work, PROXY)?, answers, result: made(of.size, of.format)?, models: Vec::new(), passes, made: 0, anew: true })
    }
}

/// Parameters of the core's that say what this card can do, which a model is made and asked with.
fn parameters(ngx: &Ngx) -> Result<*mut Params, String> {
    let mut params = null_mut();
    // SAFETY: the core's function, and a place for the answer.
    let result = unsafe { (ngx.can)(&mut params) };
    if succeeded(result) && !params.is_null() { Ok(params) } else { Err(format!("NGX does not say what it can do ({result:#x})")) }
}

/// Whether the core offers the model here. An error says why not.
fn can() -> Result<(), String> {
    const FILE: &str = "nvngx_dlssnr.dll";
    let file = dlss::folder().join(FILE);
    if !file.is_file() {
        return Err(format!("there is no {FILE} (the launcher gets it: Get Runtimes)"));
    }
    super::streamline::verify_signature(&file)?;
    let ngx = dlss::core()?;
    let _one = dlss::state();
    let params = parameters(ngx)?;
    let map = Map { params, layout: ngx.layout };
    let [is, old, why] = [c"DLSSNR.Available", c"DLSSNR.NeedsUpdatedDriver", c"DLSSNR.FeatureInitResult"].map(|name| map.get(ngx.layout.get_i32, name));
    // SAFETY: made just now.
    unsafe { (ngx.destroy)(params) };
    tracing::info!("DLSS 5: available {is:?}, wants a newer driver {old:?}, its beginning {:#x}", why.unwrap_or_default());
    match (is, old) {
        (_, Some(1..)) => Err("it wants a newer driver".into()),
        (Some(1), _) => Ok(()),
        _ => Err("NVIDIA's driver does not offer it for this card".into()),
    }
}

/// What is said to the model when it is made, and with each picture.
fn tunes(map: &Map, of: &For, asked: &Asked) {
    map.set_u32(c"DLSSNR.Enabled", 1);
    map.set_u32(c"DLSSNR.Width", of.work[0]);
    map.set_u32(c"DLSSNR.Height", of.work[1]);
    // (How much of it is taken is the shader's affair.)
    map.set_f32(c"DLSSNR.Intensity", 1.0);
    map.set_u32(c"DLSSNR.Style", asked.style);
    map.set_f32(c"DLSSNR.LocalStructureStrength", of.detail);
    map.set_f32(c"DLSSNR.LocalToneStrength", asked.tone);
    map.set_f32(c"DLSSNR.SkinStructureStrength", asked.skin);
    map.set_u32(c"DLSSNR.UseAutoMask", asked.mask.into());
}

/// Each texture the model reads or writes, and which part of it.
const COLOUR: [&CStr; 5] = [c"DLSSNR.Color", c"DLSSNR.ColorSubrectBaseX", c"DLSSNR.ColorSubrectBaseY", c"DLSSNR.ColorSubrectWidth", c"DLSSNR.ColorSubrectHeight"];
const OUTPUT: [&CStr; 5] = [c"DLSSNR.Output", c"DLSSNR.OutputSubrectBaseX", c"DLSSNR.OutputSubrectBaseY", c"DLSSNR.OutputSubrectWidth", c"DLSSNR.OutputSubrectHeight"];
const DEPTH: [&CStr; 5] = [c"DLSSNR.Depth", c"DLSSNR.DepthSubrectBaseX", c"DLSSNR.DepthSubrectBaseY", c"DLSSNR.DepthSubrectWidth", c"DLSSNR.DepthSubrectHeight"];
const MOTION: [&CStr; 5] = [c"DLSSNR.MVec", c"DLSSNR.MVecSubrectBaseX", c"DLSSNR.MVecSubrectBaseY", c"DLSSNR.MVecSubrectWidth", c"DLSSNR.MVecSubrectHeight"];
/// Those there are none of.
const UI: [&CStr; 5] = [c"DLSSNR.UI", c"DLSSNR.UISubrectBaseX", c"DLSSNR.UISubrectBaseY", c"DLSSNR.UISubrectWidth", c"DLSSNR.UISubrectHeight"];
const UI_ALPHA: [&CStr; 5] =
    [c"DLSSNR.UIAlpha", c"DLSSNR.UIAlphaSubrectBaseX", c"DLSSNR.UIAlphaSubrectBaseY", c"DLSSNR.UIAlphaSubrectWidth", c"DLSSNR.UIAlphaSubrectHeight"];
const BACK: [&CStr; 5] =
    [c"DLSSNR.Backbuffer", c"DLSSNR.BackbufferSubrectBaseX", c"DLSSNR.BackbufferSubrectBaseY", c"DLSSNR.BackbufferSubrectWidth", c"DLSSNR.BackbufferSubrectHeight"];

fn names(map: &Map, [name, x, y, w, h]: [&CStr; 5], texture: *mut c_void, [width, height]: [u32; 2]) {
    map.set_resource(name, texture);
    [(x, 0), (y, 0), (w, width), (h, height)].into_iter().for_each(|(name, value)| map.set_u32(name, value));
}

/// # Safety
/// An open list.
unsafe fn make(list: &ID3D12GraphicsCommandList7, of: &For, asked: &Asked) -> Result<Model, String> {
    let ngx = dlss::core()?;
    let one = dlss::state();
    let mut model = Model { handle: null_mut(), params: parameters(ngx)? };
    let map = Map { params: model.params, layout: ngx.layout };
    tunes(&map, of, asked);
    for (name, value) in [(c"CreationNodeMask", 1), (c"VisibilityNodeMask", 1), (c"DLSSNR.Hint.Render.Preset", of.preset), (c"DLSSNR.UICorrection", 1)] {
        map.set_u32(name, value);
    }
    map.set_resource(c"DLSSNR.ControlMask", null_mut());
    [UI, UI_ALPHA, BACK].into_iter().for_each(|what| names(&map, what, null_mut(), [0; 2]));
    // SAFETY: the caller's; the core's parameters, and a place for the answer.
    let result = unsafe { (ngx.create)(list.as_raw(), FEATURE, model.params, &mut model.handle) };
    drop(one);
    if succeeded(result) && !model.handle.is_null() { Ok(model) } else { Err(format!("there is no model for {of:?} ({result:#x})")) }
}

impl Model {
    /// # Safety
    /// An open list; the textures live until it has run, `from` is to be read and `into` to be written.
    #[allow(clippy::too_many_arguments)]
    unsafe fn goes(
        &self,
        ngx: &Ngx,
        list: &ID3D12GraphicsCommandList7,
        from: &ID3D12Resource,
        into: &ID3D12Resource,
        input: &Input,
        of: &For,
        asked: &Asked,
        anew: bool,
    ) -> Result<(), String> {
        let _one = dlss::state();
        let map = Map { params: self.params, layout: ngx.layout };
        tunes(&map, of, asked);
        let part = |texture: &ID3D12Resource| {
            // SAFETY: a question about a live texture.
            let desc = unsafe { texture.GetDesc() };
            [input.size[0].min(desc.Width as u32), input.size[1].min(desc.Height)]
        };
        names(&map, COLOUR, from.as_raw(), of.work);
        names(&map, OUTPUT, into.as_raw(), of.work);
        names(&map, DEPTH, input.depth.as_raw(), part(&input.depth));
        names(&map, MOTION, input.motion.as_raw(), part(&input.motion));
        // (The engine's depth is 1 near and 0 far.)
        map.set_u32(c"DLSSNR.DepthInverted", 1);
        map.set_u32(c"DLSSNR.Reset", anew.into());
        let one = |v: f32| if v.is_finite() && v != 0.0 { v } else { 1.0 };
        map.set_f32(c"DLSSNR.MVecScaleX", one(input.motion_scale[0]));
        map.set_f32(c"DLSSNR.MVecScaleY", one(input.motion_scale[1]));
        // SAFETY: the caller's; the model is kept until the card is through with it.
        let result = unsafe { (ngx.evaluate)(list.as_raw(), self.handle, self.params, null()) };
        if succeeded(result) { Ok(()) } else { Err(format!("a picture failed ({result:#x})")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_works_in_a_part_of_the_picture() {
        assert_eq!([1.0, 0.5, 0.25].map(|scale| work([2560, 1440], scale)), [[2560, 1440], [1280, 720], [640, 360]]);
        // Even, but for the picture's own size, and never too small for the model or larger than the picture.
        assert_eq!((work([1367, 769], 0.5), work([1367, 769], 1.0)), ([684, 384], [1367, 769]));
        assert_eq!((work([200, 100], 0.25), work([50, 40], 0.25)), ([64, 64], [50, 40]));
    }

    #[test]
    fn an_answer_is_kept_in_what_a_shader_may_write() {
        assert_eq!(kept_as(DXGI_FORMAT_B8G8R8A8_UNORM, false), Some(DXGI_FORMAT_R8G8B8A8_UNORM));
        assert_eq!([false, true].map(|bright| kept_as(DXGI_FORMAT_R10G10B10A2_UNORM, bright)), [Some(DXGI_FORMAT_R10G10B10A2_UNORM); 2]);
        assert_eq!((kept_as(DXGI_FORMAT_R8G8B8A8_UNORM, true), kept_as(DXGI_FORMAT_R16G16B16A16_FLOAT, true)), (None, None));
    }
}

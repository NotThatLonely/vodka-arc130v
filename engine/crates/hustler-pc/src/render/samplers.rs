//! The engine's samplers (`docs/PC_RENDER.md`, "The device").
//!
//! It describes one in the console's words, which name the fields of the card there, and has 16 bytes for it, into which a description of the PC's
//! does not fit. So what is written there is a number: which one of those made so far it is.
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

use super::records::Numbers;

const TAG: u32 = u32::from_le_bytes(*b"smPC");
/// Room for as many as differ. (The engine has 128 at a time.)
const ROOM: usize = 4096;

/// A sampler's record.
pub(super) type Record = [u32; 4];
/// `D3D12_SAMPLER_DESC` as words.
pub(super) type Desc = [u32; 13];

pub(super) struct Samplers {
    numbers: Numbers<Desc>,
    /// Texels an anisotropic sampler takes at least, and whether those that only mix two levels become such ones.
    finer: (u32, bool),
    /// The setting `texture_sharpness` ([`for_upscaler`]).
    sharpness: u32,
    /// Hardware supports `D3D12_FILTER_MIN_MAG_ANISOTROPIC_MIP_POINT` (`0x54`).
    aniso_point_mip: bool,
}

fn note_bias(first: f32, second: f32, host: f32, filter: i32) {
    static FULL: AtomicBool = AtomicBool::new(false);
    static SEEN: Mutex<Vec<(u32, u32, i32)>> = Mutex::new(Vec::new());
    if FULL.load(Relaxed) {
        return;
    }
    let key = (first.to_bits(), second.to_bits(), filter);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.contains(&key) {
        return;
    }
    seen.push(key);
    FULL.store(seen.len() >= 12, Relaxed);
    tracing::debug!(first, second, host, filter = format_args!("{filter:#x}"), "samplers: title level bias pair");
}

impl Samplers {
    pub(super) fn new(aniso_point_mip: bool) -> Samplers {
        Samplers { numbers: Numbers::new(ROOM), finer: finer(), sharpness: crate::settings::texture_sharpness(), aniso_point_mip }
    }

    /// What the engine keeps for the sampler it describes. `None`: there is no room for another one.
    pub(super) fn record(&self, described: &[u32; 27]) -> Option<Record> {
        let mut d = sharpened(plain_with(described, self.aniso_point_mip), self.finer);
        let first = f32::from_bits(described[11]);
        let second = f32::from_bits(described[12]);
        d.MipLODBias += for_upscaler(second, self.sharpness);
        note_bias(first, second, d.MipLODBias, d.Filter.0);
        // SAFETY: 52 bytes of numbers.
        let words = unsafe { (&raw const d).cast::<Desc>().read() };
        Some([TAG, self.numbers.number(&words)?.into(), 0, 0])
    }

    /// What a record says.
    pub(super) fn read(&self, r: &Record) -> Option<&Desc> {
        (r[0] == TAG).then(|| self.numbers.at(r[1] as usize)).flatten()
    }
}

/// 16 texels unless the setting `anisotropic_filtering` is off or `LARP_ANISO` says otherwise (0: as the engine wants it). `LARP_ANISO_ALL=1`: the
/// others, too.
fn finer() -> (u32, bool) {
    static SAID: OnceLock<(u32, bool)> = OnceLock::new();
    *SAID.get_or_init(|| {
        let var = |name| std::env::var(name).ok();
        let set = || if crate::settings::anisotropic_filtering() { 16 } else { 0 };
        let texels = var("LARP_ANISO").and_then(|v| v.trim().parse::<u32>().ok()).map_or_else(set, |n| n.min(16));
        (texels, var("LARP_ANISO_ALL").is_some_and(|v| v.trim() == "1"))
    })
}

/// The engine's description as the PC has it. Its words: flags; how it mixes texels when it magnifies and when it shrinks (0 not, 1 four of them,
/// 2 and 3 the same with several samples), levels (0: there is only the first, 1 not, 2 two of them) and depth; what it makes of the texels (0 their mix,
/// 1 the least, 2 the greatest); how it goes on past the edges, three words; the least and the greatest level and what is added to it (decimals);
/// another such, for the upscaler ([`for_upscaler`]); samples; two words on those; the comparison; the colour past the edges, four words; the rest is
/// the console's.
#[cfg(test)]
fn plain(w: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    plain_with(w, false)
}

fn plain_with(w: &[u32; 27], aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
    const COMPARES: std::ops::RangeInclusive<u32> = 2..=7;
    let number = |i: usize| f32::from_bits(w[i]);
    let mixes = |f: u32| u32::from(f == 1 || f == 3);
    let several = w[1] >= 2 || w[2] >= 2;
    // (There the instruction says that it compares, and the sampler only how. Here a sampler that compares is another one.)
    let makes = match w[5] {
        1 => 2,
        2 => 3,
        _ => u32::from(COMPARES.contains(&w[16])),
    };
    let filter = if several {
        if aniso_point_mip && w[3] == 1 { 0x54 } else { 0x55 }
    } else {
        mixes(w[2]) << 4 | mixes(w[1]) << 2 | u32::from(w[3] == 2)
    };
    let past = |i: usize| D3D12_TEXTURE_ADDRESS_MODE(w[i] as i32);
    D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER((makes << 7 | filter) as i32),
        AddressU: past(6),
        AddressV: past(7),
        AddressW: past(8),
        MipLODBias: number(11),
        MaxAnisotropy: if several { w[13].clamp(1, 16) } else { 1 },
        ComparisonFunc: D3D12_COMPARISON_FUNC(w[16].max(1) as i32),
        BorderColor: [17, 18, 19, 20].map(number),
        MinLOD: number(9),
        MaxLOD: number(if w[3] == 0 { 9 } else { 10 }),
    }
}

/// What is taken of word 12. The engine gives its materials log2(drawn width / shown width) - 1 there while an upscaler makes the picture larger, so
/// that their textures are as fine as the picture shown and one level more. `sharpness`: 0 all of it, 1 one level less (fine patterns shimmer less), 2
/// nothing. The console's field reaches from -2 to just below 2. (VODKA 0.9.0, @ilovetoscam #1099 and @PowerGame2002 #3853.)
fn for_upscaler(given: f32, sharpness: u32) -> f32 {
    let taken = match sharpness {
        _ if !given.is_finite() => 0.0,
        2 => 0.0,
        1 if given < 0.0 => (given + 1.0).min(0.0),
        _ => given,
    };
    taken.clamp(-2.0, 31.0 / 16.0)
}

/// The picture setting of every game on the PC: surfaces seen at a slant are read with up to `texels` samples. (Not where a sampler compares, or takes
/// the least or greatest, or reads one level alone: those are for calculations.)
fn sharpened(mut d: D3D12_SAMPLER_DESC, (texels, all): (u32, bool)) -> D3D12_SAMPLER_DESC {
    let filter = d.Filter.0;
    let looks = filter >> 7 == 0 && d.ComparisonFunc.0 <= 1 && d.MinLOD < d.MaxLOD;
    let (several, two_levels) = (filter & 0x40 != 0, filter & 0x15 == 0x15);
    if texels >= 2 && looks && (several || two_levels && all) {
        if filter != 0x54 {
            d.Filter = D3D12_FILTER_ANISOTROPIC;
        }
        d.MaxAnisotropy = d.MaxAnisotropy.max(texels).min(16);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::textures::as_desc;

    fn described(filters: [u32; 3], makes: u32, compares: u32) -> [u32; 27] {
        let mut w = [0; 27];
        w[1..4].copy_from_slice(&filters);
        (w[5], w[16]) = (makes, compares);
        w[6..9].copy_from_slice(&[1, 2, 3]);
        (w[9], w[10], w[11], w[13]) = (0, 8f32.to_bits(), (-0.5f32).to_bits(), 1);
        w[17..21].copy_from_slice(&[1f32, 0.5, 0.25, 1.0].map(f32::to_bits));
        w
    }

    #[test]
    fn a_sampler_is_the_same_on_the_pc() {
        let filter = |filters, makes, compares| plain(&described(filters, makes, compares)).Filter;
        assert_eq!(filter([0, 0, 1], 0, 0), D3D12_FILTER_MIN_MAG_MIP_POINT);
        assert_eq!(filter([1, 1, 2], 0, 0), D3D12_FILTER_MIN_MAG_MIP_LINEAR);
        assert_eq!(filter([1, 0, 1], 0, 0), D3D12_FILTER_MIN_POINT_MAG_LINEAR_MIP_POINT);
        assert_eq!(filter([1, 1, 1], 0, 4), D3D12_FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT);
        assert_eq!(filter([1, 1, 1], 0, 8), D3D12_FILTER_MIN_MAG_LINEAR_MIP_POINT, "always is no comparison");
        assert_eq!(filter([1, 1, 2], 1, 0), D3D12_FILTER_MINIMUM_MIN_MAG_MIP_LINEAR);
        assert_eq!(filter([0, 0, 1], 2, 0), D3D12_FILTER_MAXIMUM_MIN_MAG_MIP_POINT);
        assert_eq!(filter([3, 3, 2], 0, 0), D3D12_FILTER_ANISOTROPIC);
        let d = plain(&described([3, 3, 2], 0, 0));
        assert_eq!((d.AddressU.0, d.AddressV.0, d.AddressW.0, d.MaxAnisotropy, d.ComparisonFunc.0), (1, 2, 3, 1, 1));
        assert_eq!((d.MipLODBias, d.MinLOD, d.MaxLOD, d.BorderColor), (-0.5, 0.0, 8.0, [1.0, 0.5, 0.25, 1.0]));
        assert_eq!(plain(&described([1, 1, 0], 0, 0)).MaxLOD, 0.0, "only the first level");
    }

    #[test]
    fn slanted_surfaces_are_read_with_more_texels() {
        let of = |filters, makes, compares, finer| {
            let d = sharpened(plain(&described(filters, makes, compares)), finer);
            (d.Filter, d.MaxAnisotropy)
        };
        assert_eq!(of([3, 3, 2], 0, 0, (16, false)), (D3D12_FILTER_ANISOTROPIC, 16));
        assert_eq!(of([3, 3, 2], 0, 0, (0, false)), (D3D12_FILTER_ANISOTROPIC, 1));
        assert_eq!(of([1, 1, 2], 0, 0, (16, false)), (D3D12_FILTER_MIN_MAG_MIP_LINEAR, 1));
        assert_eq!(of([1, 1, 2], 0, 0, (8, true)), (D3D12_FILTER_ANISOTROPIC, 8));
        assert_eq!(of([1, 1, 2], 0, 4, (8, true)), (D3D12_FILTER_COMPARISON_MIN_MAG_MIP_LINEAR, 1));
        assert_eq!(of([3, 3, 2], 2, 0, (8, true)), (D3D12_FILTER_MAXIMUM_ANISOTROPIC, 1));
        assert_eq!(of([3, 3, 0], 0, 0, (8, true)), (D3D12_FILTER_ANISOTROPIC, 1), "one level");
    }

    #[test]
    fn upscaled_materials_are_as_sharp_as_asked_for() {
        let bias = |given: f32, sharpness| {
            let mut w = described([1, 1, 2], 0, 0);
            w[12] = given.to_bits();
            let all = Samplers { numbers: Numbers::new(1), finer: (16, false), sharpness, aniso_point_mip: false };
            as_desc::<D3D12_SAMPLER_DESC, 13>(all.read(&all.record(&w).unwrap()).unwrap()).MipLODBias
        };
        // (The sampler has -0.5 of its own.)
        assert_eq!([0, 1, 2].map(|s| bias(-1.75, s)), [-2.25, -1.25, -0.5]);
        assert_eq!([0, 1, 2].map(|s| bias(-0.25, s)), [-0.75, -0.5, -0.5], "soft never blurs");
        assert_eq!([0, 1, 2].map(|s| bias(-2.5, s)), [-2.5, -2.0, -0.5], "the field ends at -2");
        assert_eq!([0, 1, 2].map(|s| bias(0.5, s)), [0.0, 0.0, -0.5], "a blur of its own");
        assert_eq!([0, 1, 2].map(|s| bias(f32::NAN, s)), [-0.5; 3]);
    }

    #[test]
    fn a_record_says_which_sampler_it_is() {
        let all = Samplers { numbers: Numbers::new(2), finer: (16, false), sharpness: 0, aniso_point_mip: false };
        let (a, b) = (described([1, 1, 2], 0, 0), described([0, 0, 1], 0, 0));
        let (first, second) = (all.record(&a).unwrap(), all.record(&b).unwrap());
        assert_ne!(first, second);
        assert_eq!(all.record(&a), Some(first));
        let d: D3D12_SAMPLER_DESC = as_desc(all.read(&second).unwrap());
        assert_eq!((d.Filter, d.MaxLOD), (D3D12_FILTER_MIN_MAG_MIP_POINT, 8.0));
        assert!(all.record(&described([3, 3, 2], 0, 0)).is_none(), "there is no room");
        assert!(all.read(&[0; 4]).is_none() && all.read(&[TAG, 7, 0, 0]).is_none());
    }
}

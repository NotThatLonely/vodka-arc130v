//! Pure-Rust compute decompiler bridge (`engine/crates/enginehook-decompiler`, GPL-3.0-or-later,
//! see `NOTICE.md`) targeting Intel Arc Xe2 (B580) `NARROW` (`form = 3`) compute entries only.
//!
//! `USUAL` (`form = 0`) is never modified, so NVIDIA and AMD remain completely untouched.
//! [`Bound5::written`] emits `VSH5` binding metadata matching `hustler-pc`'s `render/bindings.rs`.
use enginehook_decompiler::clean::{Border, Bound, Class, Clean, Element, Filter, Fold, Input, Op, Resource, Sampler, Shape, Test, Wrap};
use enginehook_decompiler::effects::Effects;
use enginehook_decompiler::engine::{self, Card, Driver, Form, Request, Samplers, Stopped};
use enginehook_decompiler::savings::Savings;
use enginehook_decompiler::write::dxil::{Faults, Host, Listed, Options, OwnWord, Place, Register, SceneWord, Slot, StartWords, Waves, Writer};
use enginehook_decompiler::write::pc_forms::{Forms, least_samplers};
use hustler_pc::render::bindings::Bindings;
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

use super::Packed;

const WORDS: Register = Register { space: 0, index: 0 };
const VIEW_DWORDS: u32 = 8;
const RAW_SHIFTS: u32 = 6 + 0x10b;
const FIRST_GROUP_X: u32 = 6 + 0x104;
const MOST_SHIFTS: usize = 16;
const FROM_TABLE: u32 = 2;
/// The buffer with the tables' words, shifts/scene flags, and element strides (`hustler-pc`, `render/plan.rs`).
const SLOT_TABLES: u8 = 252;
const SLOT_SHIFTS: u8 = 253;
const SLOT_STRIDES: u8 = 255;
const TITLE_VIEWS: u32 = 606_782;

/// A view of a table: slot, entry, shape as DXIL numbers it (bit 7: whole numbers).
type View = (u8, u32, u32);

#[derive(Default)]
struct Bound5 {
    /// Root constants the program reads: slot, word.
    constants: Vec<(u8, u8)>,
    shifts: bool,
    /// `vodka` does not split dispatches into parts (`parts.rs` absent): always `false`.
    parts: bool,
    samplers: Vec<(Sampler, bool)>,
    root: [Vec<u8>; 3],
    cbvs: Vec<(u8, u32)>,
    srvs: Vec<View>,
    uavs: Vec<View>,
    raw_srvs: usize,
    /// Samplers of tables: slot, entry.
    table_samplers: Vec<(u8, u32)>,
    /// Tables the program chooses views of, and those views.
    lists: Vec<u8>,
    chosen: Vec<Resource>,
    /// It takes views of the heap by their number.
    heap: bool,
}

fn entry(r: &Resource) -> Option<(u8, u32)> {
    match r.bound {
        Bound::Table { slot, dword, .. } if dword.is_multiple_of(VIEW_DWORDS) => Some((slot, dword / VIEW_DWORDS)),
        _ => None,
    }
}

fn shape(r: &Resource) -> Result<u32, &'static str> {
    let whole = if matches!(r.element, Element::Unsigned | Element::Signed) { 0x80 } else { 0 };
    Ok(whole
        | match r.shape {
            Shape::Bytes | Shape::Structured { .. } => return Ok(11),
            Shape::Texture1D { array: false } => 1,
            Shape::Texture2D { array: false, samples: false } => 2,
            Shape::Texture2D { array: false, samples: true } => 3,
            Shape::Texture3D => 4,
            Shape::Cube { array: false } => 5,
            Shape::Texture1D { array: true } => 6,
            Shape::Texture2D { array: true, samples: false } => 7,
            Shape::Texture2D { array: true, samples: true } => 8,
            Shape::Cube { array: true } => 9,
            Shape::Texels => 10,
            Shape::Sampler { .. } | Shape::Scene => return Err("a scene"),
        })
}

/// A structure whose elements may step off 16 bytes: only such a view may start off them.
fn steps_off(r: &Resource) -> bool {
    matches!(r.shape, Shape::Structured { stride } if !stride.is_multiple_of(16))
}

impl Bound5 {
    fn of(p: &Clean) -> Result<Self, String> {
        let mut b = Bound5::default();
        for d in &p.values {
            if let Op::Input(Input::RootConstant { slot, word }) = d.op {
                b.constants.push((slot, word));
            }
        }
        b.constants.sort_unstable();
        b.constants.dedup();
        let mut used = vec![false; p.resources.len()];
        let mut chosen = vec![false; p.resources.len()];
        for on in p.accesses.iter().flat_map(|a| a.bindings()) {
            used[on.resource.0 as usize] = true;
            if on.index.is_some() {
                chosen[on.resource.0 as usize] = true;
            }
        }
        for r in p.resources.iter().zip(chosen).filter(|r| r.1).map(|r| r.0) {
            let slot = match (&r.bound, r.class) {
                (Bound::Held(_), _) => continue,
                (Bound::Table { slot, .. }, Class::Read | Class::Write) => *slot,
                (Bound::Heap, Class::Read | Class::Write | Class::Sampler) => {
                    if r.ordered || r.element == Element::Long {
                        return Err("an odd view of the heap".into());
                    }
                    b.heap |= r.class != Class::Sampler;
                    b.chosen.push(r.clone());
                    continue;
                }
                (_, class) => return Err(format!("a chosen {class:?}")),
            };
            if r.ordered || r.element == Element::Long || r.shape == Shape::Scene || r.shape == (Shape::Structured { stride: 0 }) {
                return Err(format!("a chosen {:?}", r.shape));
            }
            entry(r).ok_or("a view between two entries")?;
            if !b.lists.contains(&slot) {
                b.lists.push(slot);
            }
            b.chosen.push(r.clone());
        }
        let used: Vec<&Resource> = p.resources.iter().zip(used).filter(|r| r.1).map(|r| r.0).collect();
        // Raw views past those with a place for their shift are found through the tables' words, which have it.
        let raw = |r: &&&Resource| {
            matches!(r.bound, Bound::Table { .. })
                && matches!(r.class, Class::Read | Class::Write)
                && shape(r) == Ok(11)
                && r.shape != (Shape::Structured { stride: 0 })
                && !r.ordered
                && r.element != Element::Long
        };
        let mut places: Vec<(u8, u32, Class)> = Vec::new();
        for r in used.iter().filter(raw).filter(|r| !b.chosen.contains(r)).copied().collect::<Vec<_>>() {
            let Some((slot, at)) = entry(r) else { continue };
            if places.contains(&(slot, at, r.class)) {
                continue;
            }
            if places.len() < MOST_SHIFTS {
                places.push((slot, at, r.class));
                continue;
            }
            if !b.lists.contains(&slot) {
                b.lists.push(slot);
            }
            b.chosen.push(r.clone());
        }
        for r in used.iter().filter(|r| !b.chosen.contains(r)).collect::<Vec<_>>() {
            match (&r.bound, r.class) {
                (Bound::Held(_) | Bound::Fixed(_), _) => {}
                (Bound::Heap, _) => return Err("a view of the heap".into()),
                (Bound::Root { slot }, class) => {
                    let list = match class {
                        Class::Constants => 0,
                        Class::Read => 1,
                        Class::Write => 2,
                        Class::Sampler => return Err("a sampler as a root view".into()),
                    };
                    if !b.root[list].contains(slot) {
                        b.root[list].push(*slot);
                    }
                }
                (Bound::Table { slot, dword, .. }, Class::Sampler) => {
                    let at = (*slot, dword / 4);
                    if !b.table_samplers.contains(&at) {
                        b.table_samplers.push(at);
                    }
                }
                (Bound::Table { .. }, class) => {
                    let (slot, at) = entry(r).ok_or("a view between two entries")?;
                    if r.shape == (Shape::Structured { stride: 0 }) {
                        return Err("elements of a size the program does not say".into());
                    }
                    if r.ordered || r.element == Element::Long {
                        return Err("a view of 64 bits or in order".into());
                    }
                    match class {
                        Class::Constants => {
                            if !b.cbvs.contains(&(slot, at)) {
                                b.cbvs.push((slot, at));
                            }
                        }
                        _ => {
                            let v = (slot, at, shape(r)?);
                            let list = if class == Class::Read { &mut b.srvs } else { &mut b.uavs };
                            if !list.contains(&v) {
                                list.push(v);
                            }
                            b.shifts |= steps_off(r);
                        }
                    }
                }
            }
        }
        // Those with a place for their shift first.
        b.srvs.sort_by_key(|v| (v.2 != 11, v.0, v.1, v.2));
        b.uavs.sort_by_key(|v| (v.2 != 11, v.0, v.1, v.2));
        b.table_samplers.sort_unstable();
        b.raw_srvs = b.srvs.iter().filter(|v| v.2 == 11).count();
        if b.raw_srvs + b.uavs.iter().filter(|v| v.2 == 11).count() > MOST_SHIFTS {
            return Err("more raw views than there are places for their shifts".into());
        }
        let own = p.resources.iter().filter_map(|r| match r.bound {
            Bound::Fixed(s) => Some((s, r.shape == Shape::Sampler { compares: true })),
            _ => None,
        });
        for s in own.chain(least_samplers(p).into_iter().map(|s| (s, false))) {
            if !b.samplers.contains(&s) {
                b.samplers.push(s);
            }
        }
        Ok(b)
    }

    fn count(&self) -> u32 {
        (self.constants.len() as u32 + 2 + self.lists.len() as u32).next_multiple_of(4)
    }

    fn written(&self) -> Vec<u8> {
        let mut out = b"VSH5".to_vec();
        fn word(out: &mut Vec<u8>, v: u32) {
            out.extend(v.to_le_bytes());
        }
        fn rows<const N: usize>(out: &mut Vec<u8>, rows: Vec<[u32; N]>) {
            word(out, rows.len() as u32);
            rows.into_iter().flatten().for_each(|v| word(out, v));
        }
        fn bytes(out: &mut Vec<u8>, bytes: Vec<u8>) {
            word(out, bytes.len() as u32);
            out.extend(bytes);
        }
        word(&mut out, 7);
        word(&mut out, 0);
        let mut words: Vec<[u32; 4]> = self.constants.iter().zip(0..).map(|(&(slot, dword), n)| [n, slot.into(), 0, dword.into()]).collect();
        if self.shifts {
            words.push([self.constants.len() as u32, 0, RAW_SHIFTS, 0]);
        }
        if self.parts {
            words.push([self.constants.len() as u32 + 1, 0, FIRST_GROUP_X, 0]);
        }
        for (&slot, n) in self.lists.iter().zip(self.constants.len() as u32 + 2..) {
            words.push([n, slot.into(), FROM_TABLE, 0]);
        }
        rows(&mut out, words);
        rows::<4>(&mut out, vec![]);
        rows(&mut out, self.samplers.iter().map(|&(s, compares)| description(&s, compares)).collect());
        let taken = (0..self.cbvs.len()).map(|n| 128 + n as u8);
        bytes(&mut out, self.root[0].iter().copied().chain(taken).collect());
        bytes(
            &mut out,
            self.root[1]
                .iter()
                .copied()
                .chain((!self.lists.is_empty()).then_some(SLOT_TABLES))
                .chain(if self.heap { vec![SLOT_SHIFTS, SLOT_STRIDES] } else { vec![] })
                .collect(),
        );
        bytes(&mut out, self.root[2].clone());
        rows::<5>(&mut out, vec![]);
        rows::<2>(&mut out, vec![]);
        (0..3).for_each(|_| word(&mut out, 0));
        // Every constant view as one that is read at places it works out: it ends where the title's ends.
        rows(&mut out, self.cbvs.iter().map(|&(slot, at)| [slot.into(), at * VIEW_DWORDS, 0, 1]).collect());
        rows::<2>(&mut out, vec![]);
        rows(&mut out, self.cbvs.iter().zip(128..).map(|(&(slot, at), b)| [b, slot.into(), at]).collect());
        rows::<4>(&mut out, vec![]);
        let views = |list: &[View]| list.iter().zip(0..).map(|(&(slot, at, shape), n)| [n, slot.into(), at, shape]).collect();
        rows(&mut out, views(&self.srvs));
        word(&mut out, self.srvs.len() as u32);
        rows(&mut out, self.table_samplers.iter().zip(0..).map(|(&(slot, at), n)| [n, slot.into(), at, 1]).collect());
        rows(&mut out, views(&self.uavs));
        word(&mut out, u32::from(!self.lists.is_empty()));
        word(&mut out, self.raw_srvs as u32);
        out.extend([0; 32]);
        out
    }
}

impl Host for Bound5 {
    fn root_constants(&self, _: u8) -> Register {
        WORDS
    }

    fn root_word(&self, slot: u8, word: u8) -> Option<OwnWord> {
        let n = self.constants.iter().position(|c| *c == (slot, word))?;
        Some(OwnWord { of: WORDS, count: self.count(), word: n as u32 })
    }

    fn first_group(&self) -> Option<OwnWord> {
        self.parts.then(|| OwnWord { of: WORDS, count: self.count(), word: self.constants.len() as u32 + 1 })
    }

    fn place(&self, r: &Resource, chosen: bool) -> Result<Place, &'static str> {
        let bound = |space, index| Ok(Place::Bound { register: Register { space, index }, shift: None });
        if matches!(r.bound, Bound::Table { .. }) && (chosen || self.chosen.contains(r)) {
            let (slot, entry) = entry(r).ok_or("a chosen view between two entries")?;
            let n = self.lists.iter().position(|s| *s == slot).ok_or("a list nobody announced")? as u32;
            let table = OwnWord { of: WORDS, count: self.count(), word: self.constants.len() as u32 + 2 + n };
            return Ok(Place::Listed(Listed { table, list: Register { space: 1, index: SLOT_TABLES.into() }, entry, whole: TITLE_VIEWS + 1 }));
        }
        match (&r.bound, r.class) {
            (Bound::Root { slot }, _) => Ok(Place::Register(Register { space: 1, index: (*slot).into() })),
            (Bound::Fixed(s), _) => {
                let compares = r.shape == Shape::Sampler { compares: true };
                bound(0, self.samplers.iter().position(|h| *h == (*s, compares)).ok_or("a sampler nobody announced")? as u32)
            }
            (Bound::Table { slot, dword, .. }, Class::Sampler) => {
                bound(2, self.table_samplers.iter().position(|h| *h == (*slot, dword / 4)).ok_or("a table's sampler nobody announced")? as u32)
            }
            (Bound::Table { .. }, Class::Constants) => {
                let at = entry(r).ok_or("a view between two entries")?;
                bound(1, 128 + self.cbvs.iter().position(|h| *h == at).ok_or("constants nobody announced")? as u32)
            }
            (Bound::Table { .. }, class) => {
                let (slot, at) = entry(r).ok_or("a view between two entries")?;
                let (list, base) = if class == Class::Read { (&self.srvs, 0) } else { (&self.uavs, self.raw_srvs) };
                let v = (slot, at, shape(r)?);
                let n = list.iter().position(|h| *h == v).ok_or("a view nobody announced")?;
                let word = OwnWord { of: WORDS, count: self.count(), word: self.constants.len() as u32 };
                let shift = steps_off(r).then(|| (word, 2 * (MOST_SHIFTS - 1 - base - n) as u32));
                Ok(Place::Bound { register: Register { space: 2, index: n as u32 }, shift })
            }
            (Bound::Heap, Class::Sampler) => Ok(Place::Slot(Slot { table: None, entry: 0, last: 2047, start: None, scene: None, element: None })),
            (Bound::Heap, Class::Read | Class::Write) => {
                // What the renderer keeps of each slot: how many bytes a raw view starts early (0x80: a scene), and how many an element has.
                let shifts = Register { space: 1, index: SLOT_SHIFTS.into() };
                Ok(Place::Slot(Slot {
                    table: None,
                    entry: 0,
                    last: TITLE_VIEWS,
                    start: Some(StartWords { words: shifts, shift: 0, mask: 15 }),
                    scene: Some(SceneWord { words: shifts, word: 0x80 }),
                    element: Some(StartWords { words: Register { space: 1, index: SLOT_STRIDES.into() }, shift: 0, mask: (1 << 30) - 1 }),
                }))
            }
            _ => Err("a view of the heap"),
        }
    }
}

/// Static sampler encoding in D3D12 numbers.
fn description(s: &Sampler, compares: bool) -> [u32; 10] {
    let linear = |f: Filter| u32::from(f != Filter::Point);
    let basic = if s.min == Filter::Anisotropic { 0x54 | linear(s.mip) } else { linear(s.min) << 4 | linear(s.mag) << 2 | linear(s.mip) };
    let kind = match s.fold {
        _ if compares => 1,
        Fold::Average => 0,
        Fold::Minimum => 2,
        Fold::Maximum => 3,
    };
    let [u, v, w] = s.wrap.map(|w| match w {
        Wrap::Wrap => 1,
        Wrap::Mirror => 2,
        Wrap::Clamp => 3,
        Wrap::Border => 4,
        Wrap::MirrorOnce => 5,
    });
    let test = match s.test {
        Test::Never => 1,
        Test::Less => 2,
        Test::Equal => 3,
        Test::LessEqual => 4,
        Test::Greater => 5,
        Test::NotEqual => 6,
        Test::GreaterEqual => 7,
        Test::Always => 8,
    };
    let border = match s.border {
        Border::TransparentBlack => 0,
        Border::OpaqueBlack => 1,
        Border::OpaqueWhite => 2,
    };
    let [bias, least, most] = [f32::from(s.lod_bias), f32::from(s.least_lod), f32::from(s.most_lod)].map(|n| (n / 256.0).to_bits());
    [basic | kind << 7, u, v, w, bias, s.anisotropy.into(), test, border, least, most]
}

struct Any(Cell<u32>);
impl Samplers for Any {
    fn slot(&self, _: &Sampler, _: bool) -> Result<u32, &'static str> {
        self.0.set(self.0.get() + 1);
        Ok(1023 + self.0.get())
    }
}

/// Target card description for Intel Arc Xe2 (B580).
const CARD: Card = Card {
    driver: Driver::Intel,
    lanes: (16, 32),
    fused_by_name: false,
    points_cut: false,
    last_view: None,
    savings: Savings::of(Driver::Intel),
};

fn options(exact: bool) -> Options {
    Options {
        forms: Forms { divide_by_reciprocal: !exact },
        waves: Waves { least: 16, most: 32, name_32: false },
        fused_by_name: false,
        gathers_atomics: false,
        masks_same_number: false,
        group_block: None,
        threads_in_quads: false,
        threads_in_line: false,
        quads_in_line: false,
        wave_held: true,
        faults: Faults { nans_dropped: exact, ..Faults::INTEL },
        savings: Savings::of(Driver::Intel),
    }
}

/// Whether `enginehook` `NARROW` generation is enabled (`LARP_PACK_ENGINEHOOK=0` disables it).
pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_PACK_ENGINEHOOK")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off"))
    })
}

/// Returns `Some(exact)` if `hash` is in the audited Intel Arc B580 `enginehook` allowlist.
pub(super) fn lookup(hash: u64) -> Option<bool> {
    ENGINEHOOK_INTEL.binary_search_by_key(&hash, |&(h, _)| h).ok().map(|i| ENGINEHOOK_INTEL[i].1)
}

/// B580-audited `enginehook` compute allowlist `(hash, exact)`, sorted by hash.
///
/// Derived from `Macko/hustler-amd` `release/amd/amd-choice.txt` (206 compute entries),
/// preserving each shader's `exact` flag, with strict exclusions for:
/// - 7 hard-pinned `ws=32` hashes (`CS_BatchCull*`: `17af15c4`, `904e1f56`, `e7ba950e`, `ec34a3f2`, `fdd56d97`; `a73284b6`, `ba8d7e91`)
/// - `0x915ed81ea580a276` (`Gather_Classified_3`, unsound in SIMD16 on Arc)
/// - `0x922e1d0ee1e19a85` (paired shadow)
/// - 10 `FINITE_PRODUCTS` water/RT reflection hashes
/// - 24 `RAY_COUNTER_PROGRAMS` hashes
/// - 17 `whole.rs` `Rule::WaveWide` hashes
/// - 9 `WAVE16_COMPUTE` sidecar hashes and `UNPAIRED_NARROW` (`0xbe6ce5d849d51127`)
/// - 16 `by_hash` (`code.rs`, `whole.rs`, `alike`/`half_wave_lds`, `counted_views`, `classifier_flags`) and `IN_16` hashes
const ENGINEHOOK_INTEL: [(u64, bool); 171] = [
    (0x00167d58cc5a78d7, false),
    (0x010a50ce68d02c16, false),
    (0x03e3e26783a5799b, true),
    (0x04be1ad677ff1627, false),
    (0x0560ac646b358460, false),
    (0x06cf47dbd76827cd, false),
    (0x07f451a14b13fecb, false),
    (0x0908c3a85098c08c, false),
    (0x09a73f5bcb3ee2e8, false),
    (0x0b66319d2ec8ee68, false),
    (0x0c028454b58543f0, false),
    (0x0d0e7097e89fd890, false),
    (0x0e366d15868e17bd, false),
    (0x0e90505eff274aa4, true),
    (0x0fc1b11eb36efdb2, false),
    (0x10efcf59eb60cca7, false),
    (0x11c215a5997ddcc1, false),
    (0x128424b3011dae43, false),
    (0x16e698c250d4e48e, false),
    (0x17e736204a05a105, false),
    (0x1c8165626a581de4, false),
    (0x1cb095c7bc126063, false),
    (0x230dfb08f981ce7b, false),
    (0x24317e785c8688e3, false),
    (0x24da8a76ee9d2bda, false),
    (0x2666062bd7f4c95d, false),
    (0x26b8bbb2e7ae4dc6, false),
    (0x27eda70a9b51b1b7, false),
    (0x2809db6c31de483d, true),
    (0x291822a279c07067, false),
    (0x2bb23624d292d127, false),
    (0x2bf91065944bcff4, true),
    (0x2c21eabe9e9c0bd4, false),
    (0x2cfa4a6ad9ef005a, false),
    (0x2d3c50b5aff0f7fb, false),
    (0x2da4beb386509b77, true),
    (0x2dc364df5d3278b8, false),
    (0x2dc602192abf6288, false),
    (0x2fe078146e7045ff, false),
    (0x32738648a576fea0, false),
    (0x34121970d8a2e435, false),
    (0x369cbe906ea72764, false),
    (0x39f0e9aeb156a61c, true),
    (0x3a79195f06d3ed85, false),
    (0x3b7b226a0af45f46, false),
    (0x3cf39f4495b908d0, false),
    (0x3d002bca51069e01, false),
    (0x437234b98c5d2b7b, false),
    (0x482d518532477e6f, false),
    (0x488b12f581b37bfc, true),
    (0x4d8fa15cf978e8a9, false),
    (0x4e296b1885c37b29, false),
    (0x4edee813f2d43b22, false),
    (0x51b2cf55e244b3f5, false),
    (0x51e19585b4753814, false),
    (0x5355f05a838bb7e0, false),
    (0x545138fdb1d94e1b, false),
    (0x55679a0547649d0b, false),
    (0x559fb027c6d5b1db, false),
    (0x565cc0b38920b229, false),
    (0x571bf6d258f65ed0, false),
    (0x577248728544d74b, true),
    (0x57b485c6089735fa, false),
    (0x5964b734c70b91eb, false),
    (0x5a51983c7d66607b, false),
    (0x5b6eed17c131f881, false),
    (0x5bb23d336331db1d, false),
    (0x5c6224a6bc3a4066, true),
    (0x5cf00dc39042edaf, true),
    (0x5d113aa6830760b6, false),
    (0x5ececdeb8cd235c2, false),
    (0x5ed77e9e8f084dea, false),
    (0x5ee34f7a7bdae85b, false),
    (0x627936a28dc0045d, false),
    (0x660814153af43185, false),
    (0x66d8f8f6a74feddb, false),
    (0x68029c67dca01425, true),
    (0x6a62009bc6a4146e, false),
    (0x731a39171b568298, false),
    (0x74f02289c9df5432, false),
    (0x7514cdc54e3c9502, false),
    (0x754e38ca2378a43e, false),
    (0x7ddd1b511732d145, false),
    (0x7f0a02863046f2cf, false),
    (0x811d22a5c9d794db, false),
    (0x82a2ad6d07417d36, false),
    (0x84cab312955c0693, false),
    (0x84eafa50504bc9ef, false),
    (0x862232eb24a1ccfd, false),
    (0x871583f211e7dae3, false),
    (0x87df99711607dd60, false),
    (0x88f6e5d9344943be, false),
    (0x8a7b68076089f7a8, false),
    (0x8cb27ccf2d50c606, false),
    (0x8d0899ce5fcf72a7, false),
    (0x8d7bf99583310094, true),
    (0x9146291b38ea9ce1, false),
    (0x914e86141fa3b37f, false),
    (0x91b10a73e48b2192, false),
    (0x93cbd0fbe56c13e3, false),
    (0x95988cc1e16f1d89, false),
    (0x969c1cef8b783b39, false),
    (0x97c8165dc4f77bea, false),
    (0x98fe5b1547cc06de, false),
    (0x9aa3629668b8e7ab, false),
    (0x9aa61fc93f91d095, false),
    (0xa14c1da4be7b9837, false),
    (0xa17ec51447e9b9f1, false),
    (0xa1bf269d5b19f025, true),
    (0xa1f6cdf8874960a9, false),
    (0xa21771c118679418, false),
    (0xa25ed0e3d4d521ba, false),
    (0xa3d1a26ad0c8c2cd, true),
    (0xa5dcdb5ab74beaeb, false),
    (0xa64f464c720ebaed, false),
    (0xab619d0b7b7684d2, false),
    (0xb0095eb50222e808, false),
    (0xb0b6a2622d6e72f0, false),
    (0xb1317a69b11072be, false),
    (0xb233a46eb9e0afed, false),
    (0xb40b3d8b444ada08, false),
    (0xb538852f58c99307, false),
    (0xb6f96675c747d36a, false),
    (0xb83629b90cd2b7bc, false),
    (0xba2ea928faffd2b0, false),
    (0xbdf438d5731d36cc, false),
    (0xbe87288ad49b521b, true),
    (0xbfad8c6743ac5977, true),
    (0xc1488f485ad606fb, false),
    (0xc18e21e30faad154, false),
    (0xc381deaed1adb29e, false),
    (0xc89f7bd38af4f529, false),
    (0xc9da71da40af2e28, false),
    (0xcabb87599722e59a, false),
    (0xcbf9b65f2249ba96, false),
    (0xd2f4f8e0e2610d8c, false),
    (0xd5131e7000dad14f, false),
    (0xd6e3a104264dd4c6, false),
    (0xd84645aebf8dca8f, false),
    (0xd894b34b80070ea1, false),
    (0xd9978c76c746d809, false),
    (0xda1656ad2910e4c7, false),
    (0xdce085c07b9414b6, false),
    (0xdd24ff46af3ae6ee, false),
    (0xdd411d22d78b3625, false),
    (0xddff4833d895caf0, false),
    (0xdffafa6052629c85, false),
    (0xe211ec7b25919742, false),
    (0xe2bbb611de6511d4, false),
    (0xe596f88f20c3ec8f, false),
    (0xe622b718b6d9b057, false),
    (0xe6d8226a6870f577, false),
    (0xe74c876bd581859b, false),
    (0xe79dd4bd900b4200, false),
    (0xeae3498e6553afa8, false),
    (0xec982aaadc623a49, false),
    (0xee153b918d4ef2c9, false),
    (0xf0c91b4d2578f5bf, true),
    (0xf0d5c40a8c448a86, false),
    (0xf11c3ddeaeb7d602, false),
    (0xf1bebc473f4923fc, false),
    (0xf1eff11f31566a6e, false),
    (0xf41afb810c1e29c6, false),
    (0xf639f0fc07d7a39b, false),
    (0xf64bac83df2ea939, false),
    (0xf753697c1c03772b, false),
    (0xf8425d3c03df62a0, false),
    (0xf8f50ab85e7b10bb, false),
    (0xfb666fb12f337286, false),
    (0xfd46520032208bed, true),
    (0xffdb43445541c981, false),
];

/// Decompiles and lowers a compute program in `container` for Intel Arc Xe2 (B580) `NARROW`.
/// Catches any panic so the caller can cleanly fall back to Wave 3A or `USUAL`.
pub(super) fn made(container: &[u8], exact: bool) -> Result<Packed, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build(container, exact))) {
        Ok(res) => res,
        Err(_) => Err("enginehook decompiler panicked".to_owned()),
    }
}

fn build(container: &[u8], exact: bool) -> Result<Packed, String> {
    let kept = RefCell::new(None);
    let tune = |p: &mut Clean| -> Result<(), Stopped> {
        enginehook_shader_tuning::tune(container, p, &|_| None)?;
        *kept.borrow_mut() = Some(p.clone());
        Ok(())
    };
    let request = Request { container, card: CARD, samplers: &Any(Cell::new(0)), form: Form::Plain, without: Effects::NONE, tune: Some(&tune) };
    // (What the last step says does not matter: only the tuned clean program in front of it is wanted.)
    let answer = engine::translate(&request, &mut Writer::default());
    let p = kept.into_inner().ok_or_else(|| answer.err().map_or_else(String::new, |e| e.to_string()))?;
    let bound = Bound5::of(&p)?;
    let shader = Writer::default().write(&p, &bound, &options(exact)).map_err(|e| e.to_string())?;
    let face = bound.written();
    Bindings::read(&face).map_err(|e| format!("the renderer refuses it: {e}"))?;
    Ok(Packed { face, code: shader.dxil })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hustler_pc::render::desc::Stage;
    use hustler_pc::render::plan::Source;

    #[test]
    fn allowlist_is_sorted_unique_and_excludes_all_protected_sets() {
        for pair in ENGINEHOOK_INTEL.windows(2) {
            assert!(pair[0].0 < pair[1].0, "allowlist not strictly sorted: {:016x} >= {:016x}", pair[0].0, pair[1].0);
        }
        assert_eq!(lookup(0x03e3e26783a5799b), Some(true));
        assert_eq!(lookup(0x00167d58cc5a78d7), Some(false));

        let pinned_ws32 = [
            0x17af_15c4_015c_b4b6u64,
            0x904e_1f56_f174_6c7a,
            0xe7ba_950e_6f1e_07a1,
            0xec34_a3f2_e09a_ed11,
            0xfdd5_6d97_a806_bcca,
            0xa732_84b6_0aa3_03ed,
            0xba8d_7e91_86d1_3c60,
        ];
        let broken_or_paired = [0x915e_d81e_a580_a276u64, 0x922e_1d0e_e1e1_9a85];
        let finite_products = [
            0x0494_59e0_c78e_0d50u64,
            0x1127_6d0c_8bbe_180a,
            0xedb8_e662_37fc_38e6,
            0x9a33_a94e_2820_9a2f,
            0x441c_0b39_40dd_fa2d,
            0x7188_3e40_620a_567a,
            0x3499_2f2b_65a7_89a5,
            0x6338_1c32_50b2_87fa,
            0x4031_c6c0_5fa7_ec48,
            0x1069_ceb5_74bc_92ca,
        ];
        let ray_counter_programs = [
            0x08e5_0a38_1bf0_a55du64,
            0x0f93_82de_7390_1605,
            0x0fa0_a1fc_b90a_8d21,
            0x1127_6d0c_8bbe_180a,
            0x306e_8053_bb5c_7b83,
            0x3592_426e_3e91_42d8,
            0x36f0_4a4e_d0ad_1d9b,
            0x381e_f164_94cc_782d,
            0x3adb_6fc8_6da1_1a5b,
            0x3d12_1c93_c7f9_a057,
            0x4031_c6c0_5fa7_ec48,
            0x41d9_4341_5588_0e8a,
            0x6d7f_e774_5ab9_c6d8,
            0x8e5d_070d_8d47_93ea,
            0x9ac4_b1d1_24bf_5473,
            0xa74a_0746_279f_960d,
            0xaeb9_3e08_8825_0bd3,
            0xb58e_b3ca_6ee4_6427,
            0xca91_c139_2fd0_98a4,
            0xcaf9_6a32_2914_5fa6,
            0xd5f6_125b_5272_3fc9,
            0xedb8_e662_37fc_38e6,
            0xf22a_76fc_b967_ee59,
            0xf76a_be01_1ea6_78b3,
        ];
        let wave_wide = [
            0x0a5e_cfee_6b79_e13bu64,
            0xbc76_c37f_9fa3_672b,
            0x12b0_005a_30bc_18a9,
            0xb271_1644_ca55_66cc,
            0x0903_8027_4598_5664,
            0xa893_b565_f109_94b2,
            0xa53a_7977_fe76_2268,
            0xbe14_e72d_8636_2031,
            0x6f22_5b64_1c5b_0708,
            0xeb9a_057a_81d1_8c42,
            0x7168_dd78_1ca7_efb9,
            0xd2b1_69b8_2f67_ec5b,
            0x0494_59e0_c78e_0d50,
            0x1127_6d0c_8bbe_180a,
            0xedb8_e662_37fc_38e6,
            0x888a_f37a_584a_cf98,
            0x2889_c213_28c6_9e58,
        ];
        let wave16_compute = [
            0x0273_7aba_304c_298au64,
            0x0873_f80d_d84a_3c5c,
            0x3592_426e_3e91_42d8,
            0x36f0_4a4e_d0ad_1d9b,
            0x6d7f_e774_5ab9_c6d8,
            0x940c_2635_dc13_12f4,
            0xb58e_b3ca_6ee4_6427,
            0xf22a_76fc_b967_ee59,
            0xf607_780a_a8e5_02d0,
        ];
        let b580_regressions = [
            0x4fb4_1636_9fc5_0b6eu64,
            0x764c_a63d_aec9_c616,
            0x776d_835d_a5ff_a646,
            0x8bbc_bda6_008e_aa37,
            0x8f9e_b68d_0c6d_d5cf,
            0xcb6a_dcc6_da26_13ff,
            0xcc7b_23cc_0b6a_8eba,
        ];
        let by_hash_and_in16 = [
            0x0a5d_4f90_47b3_dce4u64,
            0x11ee_b27c_2d15_980d,
            0x1aa2_47ed_3653_b616,
            0x2cc4_c197_ee29_e291,
            0x2f03_a2df_1050_3cef,
            0x34fb_51b8_a031_2e82,
            0x5dc3_b259_8662_2949,
            0x6697_dff1_5287_e544,
            0x8dd8_d739_047f_e557,
            0x982f_3ccc_d5c0_4294,
            0x9938_c251_a313_fe28,
            0x9991_e29f_eaa2_6e3e,
            0xb80c_d30e_37e3_fa05,
            0xce23_78e5_e871_1aad,
            0xceb5_eb68_cd99_cb07,
            0xd3e5_b737_ea7c_c150,
        ];
        for h in pinned_ws32
            .into_iter()
            .chain(broken_or_paired)
            .chain(finite_products)
            .chain(ray_counter_programs)
            .chain(wave_wide)
            .chain(wave16_compute)
            .chain(b580_regressions)
            .chain(by_hash_and_in16)
            .chain(super::super::UNPAIRED_NARROW)
        {
            assert_eq!(lookup(h), None, "protected hash {h:016x} must not be in ENGINEHOOK_INTEL");
        }
    }

    #[test]
    fn bound5_written_decodes_cleanly_via_hustler_pc_bindings() {
        let empty = Bound5::default();
        let decoded = Bindings::read(&empty.written()).expect("empty Bound5 must decode");
        assert_eq!(decoded.stage, Stage::Compute);
        assert!(decoded.words.is_empty());
        assert!(!decoded.system);

        let sampler = Sampler {
            min: Filter::Linear,
            mag: Filter::Linear,
            mip: Filter::Linear,
            anisotropy: 1,
            wrap: [Wrap::Clamp; 3],
            least_lod: 0,
            most_lod: 0x1000,
            lod_bias: 0,
            fold: Fold::Average,
            test: Test::Never,
            border: Border::TransparentBlack,
            rounds: false,
        };
        let full = Bound5 {
            constants: vec![(0, 1), (2, 3)],
            shifts: true,
            parts: false,
            samplers: vec![(sampler, false)],
            root: [vec![4], vec![5], vec![6]],
            cbvs: vec![(2, 0), (3, 7)],
            srvs: vec![(2, 1, 11), (2, 2, 2)],
            uavs: vec![(2, 4, 11), (2, 5, 0x82)],
            raw_srvs: 1,
            table_samplers: vec![(4, 1)],
            lists: vec![2],
            chosen: Vec::new(),
            heap: true,
        };
        assert_eq!(full.first_group(), None);
        let decoded = Bindings::read(&full.written()).expect("full Bound5 must decode");
        assert_eq!(decoded.stage, Stage::Compute);
        assert!(decoded.system);
        assert_eq!(decoded.root_cbvs, [4]);
        assert_eq!(decoded.root_srvs, [5]);
        assert_eq!(decoded.root_uavs, [6]);
        assert_eq!(decoded.cbvs.len(), 2);
        assert_eq!(decoded.srvs.len(), 2);
        assert_eq!(decoded.uavs.len(), 2);
        assert_eq!(decoded.samplers.len(), 1);
        assert_eq!(decoded.static_samplers.len(), 1);
        assert_eq!(decoded.bundle, 2);
        assert_eq!(decoded.words.len(), 4);
        assert!(decoded.words.contains(&(2, Source::RawShifts)));
        assert!(decoded.words.contains(&(4, Source::Table { slot: 2, packed: true })));
        assert!(!decoded.words.iter().any(|&(_, s)| s == Source::FirstGroupX));
        assert_eq!(decoded.srvs[0].1.shift_index, 15);
        assert_eq!(decoded.uavs[0].1.shift_index, 14);
        assert_eq!(decoded.raw_entries, [(2, 1), (2, 4)]);
    }

    #[test]
    fn options_target_intel_xe2_and_respect_exact_flag() {
        let fast = options(false);
        assert_eq!(fast.waves, Waves { least: 16, most: 32, name_32: false });
        assert_eq!(fast.faults, Faults::INTEL);
        assert!(fast.faults.lds_fences);
        assert_eq!(fast.savings, Savings::of(Driver::Intel));
        assert!(fast.forms.divide_by_reciprocal);
        assert!(fast.wave_held);
        assert!(!fast.gathers_atomics);
        assert!(!fast.masks_same_number);
        assert_eq!(fast.group_block, None);
        assert!(!fast.threads_in_quads);
        assert!(!fast.threads_in_line);
        assert!(!fast.quads_in_line);

        let exact = options(true);
        assert!(!exact.forms.divide_by_reciprocal);
        assert!(exact.faults.nans_dropped);
        assert!(exact.faults.meets_all);
    }

    #[test]
    fn made_returns_err_cleanly_for_invalid_container() {
        assert!(made(b"not-a-dxbc", false).is_err());
    }
}

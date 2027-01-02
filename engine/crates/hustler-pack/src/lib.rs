//! Makes `render.pack` (and an empty `render.pipelines`) from the shaders in the game files of whoever runs it: the console's programs are
//! translated by `larp-shader`, the old layer's translator, whose binding data is what `hustler-pc` reads (`render/bindings.rs`).
//!
//! `vodka prepare-shaders` (`apps/larp`) is what calls it.
//!
//! The hand-written programs are vodka's `shader-replace` (GPL-3.0-or-later): the 64 programs that trace rays do not translate well or at
//! all. What those programs read is known since the build (`reads.rs`). For others a `dxc.exe` is asked: the one `DXC` names, else the newest of the
//! Windows SDK.
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use hustler_pc::render::joined;
use larp_game::sgd5;
use larp_shader::emit::{self, HostShader};
use larp_shader::{Container, FourCC, HwStage, native_programs};

mod enginehook;
mod face;
mod reads;
mod replaced;

/// The renderer's view heap (`hustler-pc`, `render/views.rs`: SLOTS and TITLE).
const NULL_VIEW: u32 = 1_000_000 - 1;
const TITLE_VIEWS: u32 = 606_782;
/// Files above this hold no programs.
const MOST: u64 = 2 << 30;

const QUAD: u8 = 0;
const PIXEL: u8 = 2;
const MESH: u8 = 4;
const USUAL: u8 = 0;
const JOINED: u8 = 2;
/// In waves of 16 lanes, for cards that have them (`docs/INTEL_ARC.md`, "16 lanes in place of 32").
const NARROW: u8 = 3;
const COMPUTE: u8 = 3;

/// The compute programs that are quicker in 16-lane waves on Intel Arc (Xe2/Xe3), each verified on the card's clock
/// and safe in 16 lanes. (`cb6adcc6da2613ff` is excluded: neutral/slower on discrete Arc B580;
/// `915ed81ea580a276` Gather_Classified_3 is excluded: cross-half `WaveActiveBitOr` without own-bit test is unsound in Wave16.)
const IN_16: [u64; 9] = [
    0xbc6ca78d5425c179,
    0x6697dff15287e544,
    0x29be03ccaa4e353a,
    0xcf7a9d328289d2a8,
    0x982f3cccd5c04294,
    0xb80cd30e37e3fa05,
    0x11eeb27c2d15980d,
    0x4e65e4280be47b4b,
    0x9938c251a313fe28,
];

/// Compute programs that run substantially faster on Intel Arc (`NARROW` form) without shadow lane-pairing.
/// (`be6ce5d849d51127` drops from 2.72 ms to 0.87 ms on Arc B580; `922e1d0ee1e19a85` must remain paired.)
/// Intel `NARROW` compute variants are left out of this build: they are the suspect for blocky car lights at night.
/// The pack then holds only `USUAL` compute programs, which every card already runs.
const INTEL_NARROW_COMPUTE: bool = false;

const UNPAIRED_NARROW: [u64; 1] = [0xbe6ce5d849d51127];

/// Hash, stage (the pack's number), form.
type Key = (u64, u8, u8);

struct Packed {
    face: Vec<u8>,
    code: Vec<u8>,
}

/// What came of [`make`]: the console programs of the game, and how many of them are not in the pack as they should be.
pub struct Made {
    pub console: usize,
    pub failed: usize,
}

/// `known`: what the hand-written programs of this build read, by the build script of `vodka.exe`.
/// `far` hears again and again how many of how many programs are done.
pub fn make(game: &Path, out: &Path, hand: Option<&Path>, known: &str, far: &(dyn Fn(usize, usize) + Sync)) -> Result<Made, String> {
    // The programs come out of the game's files: they never go below the source tree (`.larp-root`).
    let folder = std::path::absolute(out).map_err(|e| e.to_string())?;
    if folder.ancestors().any(|a| a.join(".larp-root").exists()) {
        return Err("render.pack holds the game's programs: write it outside the source tree".to_owned());
    }
    emit::set_view_heap_limit(NULL_VIEW);
    emit::set_view_title_limit(TITLE_VIEWS);
    emit::set_host_max_wave(32);
    // (Right on every card; Intel's draws dark tiles without.)
    emit::set_host_lds_fences(true);
    // (The same: Intel's compiler fails over the other form.)
    emit::set_shadow_kills_go_on(true);
    let hand_dir = hand;
    let hand = hand_dir.map(|folder| replaced::open(folder, known)).transpose()?.unwrap_or_default();

    let console = containers(game)?;
    println!("{} console programs", console.len());
    let list: Vec<(&u64, &Vec<u8>)> = console.iter().collect();
    let made: Mutex<BTreeMap<Key, Packed>> = Mutex::default();
    let failed: Mutex<Vec<String>> = Mutex::default();
    let used = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let fail = |hash: u64, what: &str, e: String| failed.lock().unwrap().push(format!("{hash:016x} {what}: {e}"));
    in_parallel(list.len(), |i| {
        let (&hash, container) = list[i];
        far(done.fetch_add(1, Relaxed), list.len());
        let stage = match stage_of(container) {
            Ok(stage) => stage,
            Err(e) => return fail(hash, "?", e),
        };
        let shader = match hand.get(&(hash, stage)) {
            Some(own) => {
                used.fetch_add(1, Relaxed);
                own.host(container)
            }
            None => sized(|| emit::translate(container)),
        };
        let quad = (stage == PIXEL).then(|| (QUAD, sized(|| emit::translate_quad_masked(container))));
        for (stage, shader) in [(stage, shader)].into_iter().chain(quad) {
            match shader.and_then(|s| face::of(&s).map(|face| Packed { face, code: s.dxil })) {
                Ok(p) => {
                    made.lock().unwrap().insert((hash, stage, USUAL), p);
                }
                Err(e) => fail(hash, NAMES[usize::from(stage)], e),
            }
        }
    });
    let mut made = made.into_inner().unwrap();
    println!("{} programs, {} of {} hand-written ones used", made.len(), used.into_inner(), hand.len());
    println!("{} read constants at places they work out: through the tables", UNSIZED.load(Relaxed));
    let pairs = pairs(&console, &made, &fail);
    println!("{} joined programs", pairs.len());
    made.extend(pairs);

    // Collect hand-written Wave16 RT/GI sidecars (`shader-replace/wave16/<hash>.compute.dxil`).
    let mut w16_sidecars: BTreeMap<u64, std::path::PathBuf> = BTreeMap::new();
    if let Some(w16_dir) = hand_dir.map(|d| d.join("wave16")).filter(|d| d.is_dir()) {
        for entry in std::fs::read_dir(&w16_dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(hash_hex) = name.strip_suffix(".compute.dxil") else { continue };
            let Ok(hash) = u64::from_str_radix(hash_hex, 16) else { continue };
            w16_sidecars.insert(hash, path);
        }
    }

    // Pure-Rust `enginehook-decompiler` compute `NARROW` (`form = 3`) entries for B580-audited allowlist.
    // Precedence (highest to lowest):
    // 1) hand-written `shader-replace/wave16/*.compute.dxil` (`w16_sidecars`)
    // 2) `UNPAIRED_NARROW` (`be6ce5d849d51127`)
    // 3) `enginehook` (`ENGINEHOOK_INTEL`, skipping hand-written `hand` shaders)
    // 4) `IN_16` / Wave 3A general `with_intel_narrow_compute` fallback
    let enginehook_candidates: Vec<(u64, &Vec<u8>, bool)> = if INTEL_NARROW_COMPUTE && enginehook::enabled() {
        console
            .iter()
            .filter_map(|(&hash, container)| {
                let exact = enginehook::lookup(hash)?;
                (made.contains_key(&(hash, COMPUTE, USUAL))
                    && !hand.contains_key(&(hash, COMPUTE))
                    && !UNPAIRED_NARROW.contains(&hash)
                    && !w16_sidecars.contains_key(&hash))
                .then_some((hash, container, exact))
            })
            .collect()
    } else {
        Vec::new()
    };
    let enginehook_made: Mutex<Vec<(u64, Packed)>> = Mutex::default();
    let enginehook_fallback = AtomicUsize::new(0);
    in_parallel(enginehook_candidates.len(), |i| {
        let (hash, container, exact) = enginehook_candidates[i];
        match enginehook::made(container, exact) {
            Ok(packed) => enginehook_made.lock().unwrap().push((hash, packed)),
            Err(e) => {
                enginehook_fallback.fetch_add(1, Relaxed);
                println!("enginehook fallback {hash:016x}: {e}");
            }
        }
    });
    let enginehook_made = enginehook_made.into_inner().unwrap();
    let enginehook_count = enginehook_made.len();
    let enginehook_fallback = enginehook_fallback.into_inner();
    let mut enginehook_built = std::collections::BTreeSet::new();
    for (hash, packed) in enginehook_made {
        enginehook_built.insert(hash);
        made.insert((hash, COMPUTE, NARROW), packed);
    }

    // General Intel Arc `NARROW` (`form = 3`) compute variants for eligible translated CS:
    // store ONLY when `with_intel_narrow_compute` changes the DXIL vs `USUAL` (`code != usual.code`),
    // sharing `USUAL`'s binding face ONLY when bindings are identical (`face == usual.face`).
    let narrow_candidates: Vec<(u64, &Vec<u8>)> = console
        .iter()
        .filter_map(|(&hash, container)| {
            (INTEL_NARROW_COMPUTE
                && made.contains_key(&(hash, COMPUTE, USUAL))
                && !hand.contains_key(&(hash, COMPUTE))
                && !IN_16.contains(&hash)
                && !UNPAIRED_NARROW.contains(&hash)
                && !w16_sidecars.contains_key(&hash)
                && !enginehook_built.contains(&hash)
                && emit::intel_narrow_compute_eligible(container))
            .then_some((hash, container))
        })
        .collect();
    let narrow_made: Mutex<Vec<(u64, Packed)>> = Mutex::default();
    in_parallel(narrow_candidates.len(), |i| {
        let (hash, container) = narrow_candidates[i];
        let Some(usual) = made.get(&(hash, COMPUTE, USUAL)) else {
            return;
        };
        if let Ok(s) = sized(|| emit::with_intel_narrow_compute(|| emit::translate(container)))
            && let Ok(face) = face::of(&s)
            && let Some(packed) = narrow_diff_packed(usual, face, s.dxil)
        {
            narrow_made.lock().unwrap().push((hash, packed));
        }
    });
    let narrow_made = narrow_made.into_inner().unwrap();
    let general_narrow_count = narrow_made.len();
    for (hash, packed) in narrow_made {
        made.insert((hash, COMPUTE, NARROW), packed);
    }

    let mut in16_count = 0usize;
    for (hash, container) in IN_16
        .iter()
        .filter(|_| INTEL_NARROW_COMPUTE)
        .filter(|h| !enginehook_built.contains(h))
        .filter_map(|&h| Some((h, console.get(&h)?)))
    {
        let usual = made.get(&(hash, COMPUTE, USUAL)).map(|p| &p.face);
        // Keep `IN_16` at WaveSize(16) while enabling Intel `NARROW` compute passes.
        match sized(|| emit::with_intel_narrow_compute(|| emit::with_waves_of_16(|| emit::translate(container))))
            .and_then(|s| Ok((face::of(&s)?, s.dxil)))
        {
            Ok((face, code)) if Some(&face) == usual => {
                made.insert((hash, COMPUTE, NARROW), Packed { face: Vec::new(), code });
                in16_count += 1;
            }
            Ok((face, code)) => {
                made.insert((hash, COMPUTE, NARROW), Packed { face, code });
                in16_count += 1;
            }
            Err(e) => fail(hash, "in 16 lanes", e),
        }
    }
    let mut unpaired_count = 0usize;
    for (hash, container) in UNPAIRED_NARROW.iter().filter(|_| INTEL_NARROW_COMPUTE).filter_map(|&h| Some((h, console.get(&h)?))) {
        let usual = made.get(&(hash, COMPUTE, USUAL)).map(|p| &p.face);
        match sized(|| emit::without_paired_shadows(|| emit::translate(container)))
            .and_then(|s| Ok((face::of(&s)?, s.dxil)))
        {
            Ok((face, code)) => {
                let face = if Some(&face) == usual { Vec::new() } else { face };
                made.insert((hash, COMPUTE, NARROW), Packed { face, code });
                unpaired_count += 1;
            }
            Err(e) => fail(hash, "unpaired narrow", e),
        }
    }
    // Hand-written Wave16 RT/GI sidecars (`shader-replace/wave16/<hash>.compute.dxil`), highest precedence, sharing the USUAL entry's bindings.
    let mut wave16_count = 0usize;
    for (hash, path) in w16_sidecars {
        if !INTEL_NARROW_COMPUTE {
            continue;
        }
        if !made.contains_key(&(hash, COMPUTE, USUAL)) {
            continue;
        }
        match std::fs::read(&path) {
            Ok(code) => {
                made.insert((hash, COMPUTE, NARROW), Packed { face: Vec::new(), code });
                wave16_count += 1;
            }
            Err(e) => fail(hash, "hand wave16", e.to_string()),
        }
    }
    println!(
        "{} narrow compute programs ({general_narrow_count} general, {in16_count} in_16, {enginehook_count} enginehook [{enginehook_fallback} fallback], {unpaired_count} unpaired, {wave16_count} wave16)",
        general_narrow_count + in16_count + enginehook_count + unpaired_count + wave16_count
    );
    let failed = failed.into_inner().unwrap();
    failed.iter().for_each(|f| println!("not in the pack: {f}"));
    println!("{} failed", failed.len());
    write(out, &made).map_err(|e| format!("{}: {e}", out.display()))?;
    // The list of pipelines to have ready at the start: the game adds what it creates to a list of its own.
    let ready = out.with_extension("pipelines");
    if !ready.exists() {
        std::fs::write(&ready, b"VICPSOS1").map_err(|e| format!("{}: {e}", ready.display()))?;
    }
    let bad: std::collections::BTreeSet<&str> = failed.iter().filter_map(|f| f.split(' ').next()).collect();
    Ok(Made { console: console.len(), failed: bad.len() })
}

const NAMES: [&str; 5] = ["quad", "vertex", "pixel", "compute", "mesh"];

/// Builds a `NARROW` pack entry only when `code` differs from `usual.code`,
/// sharing `USUAL`'s bindings (`Vec::new()`) only when `face == usual.face`.
fn narrow_diff_packed(usual: &Packed, face: Vec<u8>, code: Vec<u8>) -> Option<Packed> {
    if code == usual.code {
        return None;
    }
    let face = if face == usual.face { Vec::new() } else { face };
    Some(Packed { face, code })
}

fn translated(f: impl FnOnce() -> Result<HostShader, larp_shader::ShaderError>) -> Result<HostShader, String> {
    // (A translator's assert is one program less, not the end of the pack.)
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| emit::with_direct_tables(false, f))) {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err("the translator panicked".to_owned()),
    }
}

/// A translation that reads no constants at places it works out from a buffer bound by its address alone, which has no size: Intel's cards read
/// far behind it for the lanes that sit idle, and are lost (vodka's `LARP_SIZED_CONSTANTS`).
fn sized(f: impl Fn() -> Result<HostShader, larp_shader::ShaderError>) -> Result<HostShader, String> {
    let s = translated(&f)?;
    let computes = |&(_, slot, entry): &(u8, u8, u32)| s.constant_reads.iter().any(|&(at, dword, _, computed)| computed > 0 && (at, dword) == (slot, entry * 8));
    if s.promoted_cbvs.iter().any(computes) {
        UNSIZED.fetch_add(1, Relaxed);
        return translated(|| emit::with_promote_cbvs_disabled(&f));
    }
    Ok(s)
}

static UNSIZED: AtomicUsize = AtomicUsize::new(0);

fn stage_of(container: &[u8]) -> Result<u8, String> {
    let c = Container::parse(container).map_err(|e| e.to_string())?;
    let part = c.part(FourCC::DXIL).ok_or("no DXIL part")?;
    let programs = native_programs(part.data).map_err(|e| e.to_string())?;
    let stage = programs.iter().find_map(|p| match p.stage {
        HwStage::Vs => Some(1),
        HwStage::Ps => Some(PIXEL),
        HwStage::Cs => Some(COMPUTE),
        HwStage::Ms => Some(MESH),
        _ => None,
    });
    stage.ok_or_else(|| "no vertex, pixel, compute or mesh program".to_owned())
}

fn in_parallel(count: usize, each: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            // (The translator recurses deeply on some programs.)
            let work = || {
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= count {
                        break;
                    }
                    each(i);
                }
            };
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, work).expect("a thread");
        }
    });
}

/// Every console container of the game's files by its hash: the first eight bytes of its BLAKE3, as the renderer names programs.
fn containers(game: &Path) -> Result<BTreeMap<u64, Vec<u8>>, String> {
    let mut out = BTreeMap::new();
    let mut add = |bytes: &[u8]| {
        let is_console = Container::parse(bytes).is_ok_and(|c| {
            c.part(FourCC::DXIL).is_some_and(|p| native_programs(p.data).is_ok_and(|n| !n.is_empty()))
        });
        if is_console {
            let hash = u64::from_be_bytes(blake3::hash(bytes).as_bytes()[..8].try_into().expect("eight of 32 bytes"));
            out.entry(hash).or_insert_with(|| bytes.to_vec());
        }
    };
    let files = std::fs::read_dir(game).map_err(|e| format!("{}: {e}", game.display()))?;
    for file in files.filter_map(Result::ok) {
        let path = file.path();
        let known = path.extension().is_some_and(|e| ["exe", "dll", "rpf"].iter().any(|k| e.eq_ignore_ascii_case(k)));
        if !known || file.metadata().map_or(true, |m| m.len() > MOST) {
            continue;
        }
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if sgd5::is_sgd5(&data) {
            let records: Vec<_> = sgd5::records(&data).collect();
            let unpacked: Vec<Mutex<Option<Vec<u8>>>> = records.iter().map(|_| Mutex::default()).collect();
            in_parallel(records.len(), |i| *unpacked[i].lock().unwrap() = records[i].unpack());
            unpacked.into_iter().filter_map(|m| m.into_inner().unwrap()).for_each(|bytes| add(&bytes));
        }
        for at in memchr::memmem::find_iter(&data, b"DXBC") {
            if let Ok(c) = Container::parse(&data[at..]) {
                add(c.raw);
            }
        }
    }
    if out.is_empty() { Err(format!("no console programs in {}", game.display())) } else { Ok(out) }
}

/// The halves of mesh and pixel pairs joined with each other (`hustler-pc`, `render/joined.rs`): for each mesh program whose usual form
/// hands on its position alone, one for each set of values a pixel program takes. Which mesh program a pixel program is drawn with is not in
/// the files, so a pair is made where the renderer's list names its key.
fn pairs(console: &BTreeMap<u64, Vec<u8>>, made: &BTreeMap<Key, Packed>, fail: &(impl Fn(u64, &str, String) + Sync)) -> BTreeMap<Key, Packed> {
    let wanted: HashMap<u64, Vec<u64>> = console.keys().map(|&h| (h, joined::forms(h).collect::<Vec<_>>())).filter(|w| !w.1.is_empty()).collect();
    let meshes: Vec<(u64, &Vec<u8>, &Packed)> =
        wanted.keys().filter_map(|&h| Some((h, console.get(&h)?, made.get(&(h, MESH, USUAL))?))).collect();
    let pixels: Vec<(u64, &Packed)> = made.iter().filter(|(k, _)| k.1 == PIXEL && k.2 == USUAL).map(|(k, p)| (k.0, p)).collect();
    let out: Mutex<BTreeMap<Key, Packed>> = Mutex::default();
    in_parallel(pixels.len(), |i| {
        let (hash, pixel) = pixels[i];
        let mut fits = false;
        for &(mesh, container, usual) in &meshes {
            let Ok(key) = emit::link_key(container, &pixel.code) else { continue };
            let key = mesh ^ key;
            if !wanted[&mesh].contains(&key) {
                continue;
            }
            fits = true;
            if out.lock().unwrap().contains_key(&(key, MESH, JOINED)) {
                continue;
            }
            match translated(|| emit::link_mesh(container, &usual.code, &pixel.code, false).map(|s| s.expect("its usual form hands on less"))) {
                Ok(s) => {
                    out.lock().unwrap().insert((key, MESH, JOINED), Packed { face: Vec::new(), code: s.dxil });
                }
                Err(e) => fail(mesh, "joined mesh", e),
            }
        }
        for (stage, quad) in [(PIXEL, false), (QUAD, true)] {
            if fits {
                match translated(|| emit::link_pixel(&console[&hash], quad, false)) {
                    Ok(s) => {
                        out.lock().unwrap().insert((hash, stage, JOINED), Packed { face: Vec::new(), code: s.dxil });
                    }
                    Err(e) => fail(hash, "joined pixel", e),
                }
            }
        }
    });
    let out = out.into_inner().unwrap();
    for (&mesh, &key) in wanted.iter().flat_map(|(mesh, keys)| keys.iter().map(move |key| (mesh, key))) {
        if !out.contains_key(&(key, MESH, JOINED)) {
            fail(mesh, "joined mesh", format!("no pixel program takes the values of {key:016x}"));
        }
    }
    out
}

fn write(path: &Path, programs: &BTreeMap<Key, Packed>) -> std::io::Result<()> {
    use std::io::Write;
    let new = path.with_extension("new");
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&new)?);
    out.write_all(b"HUSTLER2")?;
    out.write_all(&(programs.len() as u32).to_le_bytes())?;
    out.write_all(&[0; 4])?;
    let mut at = (16 + 56 * programs.len()) as u64;
    for (&(hash, stage, form), p) in programs {
        out.write_all(&hash.to_le_bytes())?;
        out.write_all(&[stage, form, 0, 0])?;
        out.write_all(&(p.code.len() as u32).to_le_bytes())?;
        out.write_all(&at.to_le_bytes())?;
        out.write_all(&[0; 16])?;
        out.write_all(&blake3::hash(&p.code).as_bytes()[..8])?;
        out.write_all(&(p.face.len() as u32).to_le_bytes())?;
        out.write_all(&[0; 4])?;
        at += (p.face.len() + p.code.len()) as u64;
    }
    for p in programs.values() {
        out.write_all(&p.face)?;
        out.write_all(&p.code)?;
    }
    out.into_inner()?.sync_all()?;
    std::fs::rename(new, path)?;
    println!("{} programs, {} MB: {}", programs.len(), at >> 20, path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_diff_deduplicates_identical_dxil_and_shares_matching_bindings() {
        let usual = Packed { face: vec![1, 2, 3], code: vec![10, 20, 30] };
        // Identical DXIL must be deduplicated (not stored in NARROW).
        assert!(narrow_diff_packed(&usual, vec![1, 2, 3], vec![10, 20, 30]).is_none());
        // Different DXIL with matching bindings stores empty face to inherit USUAL's bindings.
        let shared = narrow_diff_packed(&usual, vec![1, 2, 3], vec![10, 99, 30]).expect("diff code");
        assert!(shared.face.is_empty());
        assert_eq!(shared.code, vec![10, 99, 30]);
        // Different DXIL with changed bindings preserves its own binding face.
        let custom = narrow_diff_packed(&usual, vec![4, 5], vec![10, 99, 30]).expect("diff face");
        assert_eq!(custom.face, vec![4, 5]);
        assert_eq!(custom.code, vec![10, 99, 30]);
    }

    #[test]
    fn intel_narrow_eligibility_rejects_invalid_and_covers_pinned_exclusions() {
        assert!(!emit::intel_narrow_compute_eligible(b"not-a-dxbc"));
        // Verify UNPAIRED_NARROW and IN_16 sets don't overlap each other.
        for h in UNPAIRED_NARROW {
            assert!(!IN_16.contains(&h));
        }
    }
}

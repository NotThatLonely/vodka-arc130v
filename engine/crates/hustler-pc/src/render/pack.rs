//! `native.pack`: the finished PC programs of the whole game in one file.
//!
//! The file, all numbers little endian: `HUSTLER2`, the number of programs (u32), nought (u32); for each program 56 bytes, by rising key:
//! hash (u64), stage (u8, the order of [`Stage`]), form (u8), nought (u16), length of the code (u32), place in the file (u64), 24 bytes
//! that mark what it was made from, length of the binding data (u32), nought (u32); then for each its binding data and its code, a DXIL
//! container.
//!
//! It is mapped, not read: 800 MB of which a place of the game needs a few dozen, and the driver takes the code from where it lies.
//! A program's binding data is read when it is first asked for and kept.
//!
//! Of the forms three are of use here. [`USUAL`] is the program as it is. [`JOINED`] is one half of a pair of a mesh and a pixel program
//! whose values between them would not fit a mesh program's output if the mesh program handed on all it can: there the usual mesh program
//! hands on its positions alone (what the depth passes want), and the joined one the values the pixel program reads. A joined program
//! reads the same bindings as its usual form, so the file has none beside it. [`super::joined`] says which are whose. [`NARROW`] is a compute
//! program in waves of 16 lanes for the cards that have such waves ([`Pack::in_waves_of_16`]), with the bindings of the usual one where the file
//! has none beside it.
use std::cmp::Ordering;
use std::fs::File;
use std::ops::Deref;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, PrefetchVirtualMemory, UnmapViewOfFile,
    WIN32_MEMORY_RANGE_ENTRY,
};
use windows::Win32::System::Threading::GetCurrentProcess;

use super::bindings::Bindings;
use super::desc::Stage;
use super::plan::Source;

/// The user-data dword that holds the table with the material ray counters in every replacement below.
const RAY_COUNTER_TABLE_WORD: u32 = 5;

/// Programs that count traced/classified rays through a byte-address buffer (`RWByteAddressBuffer`)
/// where the title binds a typed `R32_UINT` UAV (LarpCity #1452). On Intel Xe2 (Arc B), typed UAVs
/// accessed as raw byte-address buffers silently drop atomic adds past element 64 (losing sky/far/
/// water/material reflections). Includes translated `RawAndTyped` water/glass ray pre-passes whose
/// `promote_cbvs` was disabled (`11276d0c`, `edb8e662`, `4031c6c0`). Sorted by hash for binary search.
const RAY_COUNTER_PROGRAMS: [(u64, &[u32]); 24] = [
    (0x08e5_0a38_1bf0_a55d, &[11, 15]),
    (0x0f93_82de_7390_1605, &[6]),
    (0x0fa0_a1fc_b90a_8d21, &[10, 14]),
    (0x1127_6d0c_8bbe_180a, &[11, 12]),
    (0x306e_8053_bb5c_7b83, &[8]),
    (0x3592_426e_3e91_42d8, &[9, 11, 12]),
    (0x36f0_4a4e_d0ad_1d9b, &[9]),
    (0x381e_f164_94cc_782d, &[10, 14]),
    (0x3adb_6fc8_6da1_1a5b, &[8]),
    (0x3d12_1c93_c7f9_a057, &[9]),
    (0x4031_c6c0_5fa7_ec48, &[13]),
    (0x41d9_4341_5588_0e8a, &[11, 15]),
    (0x6d7f_e774_5ab9_c6d8, &[11, 15]),
    (0x8e5d_070d_8d47_93ea, &[11, 15]),
    (0x9ac4_b1d1_24bf_5473, &[8]),
    (0xa74a_0746_279f_960d, &[9, 11, 12]),
    (0xaeb9_3e08_8825_0bd3, &[9, 11, 12]),
    (0xb58e_b3ca_6ee4_6427, &[9, 11, 12]),
    (0xca91_c139_2fd0_98a4, &[6]),
    (0xcaf9_6a32_2914_5fa6, &[11]),
    (0xd5f6_125b_5272_3fc9, &[6]),
    (0xedb8_e662_37fc_38e6, &[11, 12]),
    (0xf22a_76fc_b967_ee59, &[8]),
    (0xf76a_be01_1ea6_78b3, &[6]),
];

fn raw_ray_counters() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = super::card::for_intel("LARP_RAW_RAY_COUNTERS");
        if on {
            tracing::info!("PC renderer: traced-ray material counters bound raw for {} programs (LARP_RAW_RAY_COUNTERS)", RAY_COUNTER_PROGRAMS.len());
        }
        on
    })
}

fn add_ray_counter_entries(hash: u64, read: &mut Bindings) {
    let Ok(at) = RAY_COUNTER_PROGRAMS.binary_search_by_key(&hash, |p| p.0) else { return };
    let Some(slot) = read.words.iter().find_map(|&(idx, src)| match src {
        Source::Table { slot, .. } if idx == RAY_COUNTER_TABLE_WORD => Some(slot),
        _ => None,
    }) else {
        return;
    };
    for &entry in RAY_COUNTER_PROGRAMS[at].1 {
        read.raw_entries.push((slot, entry));
    }
    read.raw_entries.sort_unstable();
    read.raw_entries.dedup();
}

const TAG: &[u8; 8] = b"HUSTLER2";
const HEAD: usize = 16;
const ENTRY: usize = 56;
const STAGES: [Stage; 5] = [Stage::Quad, Stage::Vertex, Stage::Pixel, Stage::Compute, Stage::Mesh];

/// A program as it is.
const USUAL: u8 = 0;
/// One half of a mesh and pixel pair joined with each other.
const JOINED: u8 = 2;
/// A compute program in waves of 16 lanes.
const NARROW: u8 = 3;

/// The file in memory, for as long as anything of it is in use.
struct Map {
    at: *const u8,
    len: usize,
}
// SAFETY: a read-only view of a file, unmapped by the last owner.
unsafe impl Send for Map {}
// SAFETY: as above, nobody writes it.
unsafe impl Sync for Map {}

impl Map {
    fn of(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let len = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?.len();
        // (An empty file cannot be mapped.)
        if len < HEAD as u64 {
            return Err(format!("{}: {len} bytes are no pack of programs", path.display()));
        }
        // SAFETY: a read-only mapping of the whole open file. The view keeps the mapping and the file alive by itself, so both handles
        // may go. Opened as `File` opens it, others may still replace the file by renaming another over it, but not shorten it while it
        // is mapped.
        let at = unsafe {
            let mapping = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, 0, None).map_err(|e| format!("{}: {e}", path.display()))?;
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            let why = windows::core::Error::from_thread();
            let _ = CloseHandle(mapping);
            if view.Value.is_null() {
                return Err(format!("{}: {why}", path.display()));
            }
            view.Value
        };
        Ok(Self { at: at.cast::<u8>(), len: len as usize })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the view is `len` bytes and lives as long as this.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: the view made in `of`, unmapped once.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.at.cast_mut().cast() });
        }
    }
}

struct Entry {
    hash: u64,
    stage: Stage,
    form: u8,
    at: usize,
    bindings: usize,
    code: usize,
    read: OnceLock<Result<Arc<Bindings>, String>>,
}

impl Entry {
    fn key(&self) -> (u64, Stage, u8) {
        (self.hash, self.stage, self.form)
    }
}

/// The code of a program: a DXIL container in the mapped file.
#[derive(Clone)]
pub struct Code {
    map: Arc<Map>,
    at: usize,
    len: usize,
}

impl Deref for Code {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.map.bytes()[self.at..self.at + self.len]
    }
}

/// A finished program.
#[derive(Clone)]
pub struct Program {
    pub code: Code,
    pub bindings: Arc<Bindings>,
}

pub struct Pack {
    map: Arc<Map>,
    /// The programs of the two forms, by rising key.
    programs: Vec<Entry>,
    /// See [`Self::with_others`].
    others: Option<PathBuf>,
    /// See [`Self::in_waves_of_16`].
    narrow: bool,
}

impl Pack {
    /// Has Windows read all of the file, in order, while others go on. For whoever is about to look into every program: one by one, a hard disk
    /// takes ten times as long.
    pub fn read_ahead(&self) {
        let map = self.map.clone();
        let read = move || {
            let all = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: map.at.cast_mut().cast(), NumberOfBytes: map.len };
            // SAFETY: the view is there as long as this.
            if let Err(e) = unsafe { PrefetchVirtualMemory(GetCurrentProcess(), &[all], 0) } {
                tracing::debug!("the programs are read as they are needed: {e}");
            }
        };
        let _ = std::thread::Builder::new().name("pc-pack".into()).spawn(read);
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let map = Map::of(path)?;
        let programs = index(map.bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { map: Arc::new(map), programs, others: None, narrow: false })
    }

    /// Programs of a folder run in the place of the pack's, for tests: the code of `<hash>.<stage>.dxil`, with the bindings of the one it
    /// stands in for.
    pub(crate) fn with_others(self, folder: Option<PathBuf>) -> Self {
        Self { others: folder, ..self }
    }

    /// Whether the card has waves of 16 lanes: then the programs that are quicker so run in them.
    pub(crate) fn in_waves_of_16(self, has: bool) -> Self {
        Self { narrow: has, ..self }
    }

    fn other(&self, hash: u64, stage: Stage) -> Option<(Code, Option<Vec<u8>>)> {
        let dir = self.others.as_ref()?;
        let stem = format!("{hash:016x}.{}", name(stage).replace(' ', "-"));
        let file = dir.join(format!("{stem}.dxil"));
        let map = Map::of(&file).ok()?;
        let face = std::fs::read(dir.join(format!("{stem}.face"))).ok();
        tracing::warn!(file = %file.display(), has_face = face.is_some(), "PC renderer: a program of a folder runs in the place of the pack's");
        Some((Code { at: 0, len: map.len, map: Arc::new(map) }, face))
    }

    /// Whether it has a finished program `hash` of `stage`.
    pub(super) fn has(&self, hash: u64, stage: Stage) -> bool {
        self.entry((hash, stage, USUAL)).is_some()
    }

    fn entry(&self, key: (u64, Stage, u8)) -> Option<&Entry> {
        self.programs.binary_search_by(|e| e.key().cmp(&key)).ok().map(|i| &self.programs[i])
    }

    /// Program `hash` of `stage`; none where the pack does not have it or its binding data does not read ([`Self::program`] says which).
    pub fn find(&self, hash: u64, stage: Stage) -> Option<Program> {
        self.program(hash, stage).ok()
    }

    /// [`Self::find`] with the reason.
    pub fn program(&self, hash: u64, stage: Stage) -> Result<Program, String> {
        let entry = self.entry((hash, stage, USUAL)).ok_or_else(|| format!("no finished {} program {hash:016x} in the pack", name(stage)))?;
        let decode = |e: &Entry| -> Result<Arc<Bindings>, String> {
            e.read
                .get_or_init(|| {
                    let mut read = Bindings::read(&self.map.bytes()[e.at..e.at + e.bindings])?;
                    let of = if stage == Stage::Quad { Stage::Pixel } else { stage };
                    if read.stage != of {
                        return Err(format!("its binding data is that of a {} program", name(read.stage)));
                    }
                    if read.system {
                        let code = &self.map.bytes()[e.at + e.bindings..e.at + e.bindings + e.code];
                        read.heap_raw_uav = super::dxil_scan::heap_raw_uav(code);
                    }
                    if stage == Stage::Compute && raw_ray_counters() {
                        add_ray_counter_entries(hash, &mut read);
                    }
                    Ok(Arc::new(read))
                })
                .clone()
                .map_err(|e| format!("{} program {hash:016x}: {e}", name(stage)))
        };
        let narrow = self.narrow.then(|| self.entry((hash, stage, NARROW))).flatten();
        let mut bindings = match narrow {
            Some(n) if n.bindings > 0 => decode(n)?,
            _ => decode(entry)?,
        };
        let code = if let Some((other, face)) = self.other(hash, stage) {
            if let Some(face_bytes) = face {
                let mut read = Bindings::read(&face_bytes).map_err(|e| format!("{} swap {hash:016x}: {e}", name(stage)))?;
                let of = if stage == Stage::Quad { Stage::Pixel } else { stage };
                if read.stage != of {
                    return Err(format!("{} swap {hash:016x}: binding stage mismatch", name(stage)));
                }
                if read.system {
                    read.heap_raw_uav = super::dxil_scan::heap_raw_uav(&other);
                }
                if stage == Stage::Compute && raw_ray_counters() {
                    add_ray_counter_entries(hash, &mut read);
                }
                bindings = Arc::new(read);
            } else if bindings.system {
                let scanned = super::dxil_scan::heap_raw_uav(&other);
                if scanned != bindings.heap_raw_uav {
                    let mut updated = (*bindings).clone();
                    updated.heap_raw_uav = scanned;
                    bindings = Arc::new(updated);
                }
            }
            other
        } else {
            let chosen = narrow.unwrap_or(entry);
            let code = self.code(chosen);
            if narrow.is_some_and(|n| n.bindings == 0) && bindings.system {
                let scanned = super::dxil_scan::heap_raw_uav(&code);
                if scanned != bindings.heap_raw_uav {
                    let mut updated = (*bindings).clone();
                    updated.heap_raw_uav = scanned;
                    bindings = Arc::new(updated);
                }
            }
            code
        };
        Ok(Program { code, bindings })
    }

    /// The code of a joined program: of `stage` `Mesh` under a key of [`super::joined`], of `Pixel` or `Quad` under the program's hash.
    /// What it reads stands with the usual form.
    pub fn joined(&self, key: u64, stage: Stage) -> Option<Code> {
        self.entry((key, stage, JOINED)).map(|e| self.code(e))
    }

    fn code(&self, entry: &Entry) -> Code {
        Code { map: self.map.clone(), at: entry.at + entry.bindings, len: entry.code }
    }

    /// The keys of its joined programs of `stage`, rising.
    #[cfg(test)]
    pub(crate) fn joined_keys(&self, stage: Stage) -> impl Iterator<Item = u64> + '_ {
        self.programs.iter().filter(move |e| e.form == JOINED && e.stage == stage).map(|e| e.hash)
    }

    /// The programs it has as they are.
    pub fn programs(&self) -> impl Iterator<Item = (u64, Stage)> + '_ {
        self.programs.iter().filter(|e| e.form == USUAL).map(|e| (e.hash, e.stage))
    }
}

/// The stage's name in a message.
pub(super) fn name(stage: Stage) -> &'static str {
    match stage {
        Stage::Quad => "quad mask pixel",
        Stage::Vertex => "vertex",
        Stage::Pixel => "pixel",
        Stage::Compute => "compute",
        Stage::Mesh => "mesh",
    }
}

/// The entries of the forms we use, sorted, every one inside the file and every code a container of its length.
fn index(file: &[u8]) -> Result<Vec<Entry>, String> {
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().expect("four bytes"));
    let u64_at = |at: usize| u64::from_le_bytes(file[at..at + 8].try_into().expect("eight bytes"));
    if file.len() < HEAD || !file.starts_with(TAG) {
        return Err("not a pack of programs".to_owned());
    }
    let count = u32_at(8) as usize;
    let data = HEAD + count * ENTRY;
    if data > file.len() {
        return Err(format!("a list of {count} programs in {} bytes", file.len()));
    }
    let mut out = Vec::with_capacity(count);
    for e in (HEAD..data).step_by(ENTRY) {
        let (hash, stage, form) = (u64_at(e), file[e + 8], file[e + 9]);
        let (code, at, bindings) = (u32_at(e + 12) as usize, u64_at(e + 16), u32_at(e + 48) as usize);
        let end = at.checked_add((bindings + code) as u64);
        if at < data as u64 || end.is_none_or(|end| end > file.len() as u64) {
            return Err(format!("program {hash:016x} lies outside the file"));
        }
        let Some(&stage) = STAGES.get(usize::from(stage)) else {
            return Err(format!("program {hash:016x} of stage number {stage}"));
        };
        if [USUAL, JOINED, NARROW].contains(&form) {
            out.push(Entry { hash, stage, form, at: at as usize, bindings, code, read: OnceLock::new() });
        }
    }
    // (Written in this order; what a search depends on is not taken on trust.)
    out.sort_by_key(Entry::key);
    match out.windows(2).find(|p| p[0].key().cmp(&p[1].key()) == Ordering::Equal) {
        Some(twice) => Err(format!("program {:016x} stands in it twice", twice[0].hash)),
        None => Ok(out),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::bindings::tests::{Data, MESH, PIXEL, VERTEX};
    use super::*;

    /// The pack of this PC, for the tests that go through all of it (another one: `HUSTLER_TEST_PACK=<file>`).
    pub(crate) fn real() -> PathBuf {
        std::env::var_os("HUSTLER_TEST_PACK").map_or_else(|| PathBuf::from(r"WORK\Larp\bin-htest\shader-replace\native.pack"), PathBuf::from)
    }

    /// A pack to write: hash, stage, form, binding data, code.
    pub(crate) fn written(programs: &[(u64, u8, u8, Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut at = (HEAD + ENTRY * programs.len()) as u64;
        let mut out = TAG.to_vec();
        out.extend((programs.len() as u32).to_le_bytes());
        out.extend([0; 4]);
        for (hash, stage, form, bindings, code) in programs {
            out.extend(hash.to_le_bytes());
            out.extend([*stage, *form, 0, 0]);
            out.extend((code.len() as u32).to_le_bytes());
            out.extend(at.to_le_bytes());
            out.extend([0xee; 24]);
            out.extend((bindings.len() as u32).to_le_bytes());
            out.extend([0; 4]);
            at += (bindings.len() + code.len()) as u64;
        }
        for (.., bindings, code) in programs {
            out.extend(bindings);
            out.extend(code);
        }
        out
    }

    /// A pack of these programs from a file of its own.
    pub(crate) fn pack(name: &str, programs: &[(u64, u8, u8, Vec<u8>, Vec<u8>)]) -> Pack {
        let dir = std::env::temp_dir().join("hustler_pc_render_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}-{}.pack", std::process::id()));
        std::fs::write(&path, written(programs)).unwrap();
        let pack = Pack::open(&path).unwrap();
        // (Mapped, it cannot go: the next run of the test writes over it.)
        let _ = std::fs::remove_file(&path);
        pack
    }

    #[test]
    fn a_program_is_found_by_hash_and_stage_with_its_bindings() {
        let pixel = Data::of(PIXEL).with_words(3).written();
        let pack = pack(
            "found",
            &[
                (7, 0, 0, Data::of(PIXEL).with_words(6).written(), b"the quad one".to_vec()),
                (7, 2, 0, pixel, b"the pixel one".to_vec()),
                (7, 2, 1, vec![1], b"another form".to_vec()),
                (7, 2, 2, vec![], b"joined".to_vec()),
                (3, 4, 0, Data::of(MESH).written(), b"a mesh".to_vec()),
                (4, 1, 0, Data::of(PIXEL).written(), b"says pixel".to_vec()),
                (5, 1, 0, b"VSH5 and nonsense".to_vec(), b"x".to_vec()),
            ],
        );
        let found = pack.find(7, Stage::Pixel).unwrap();
        assert_eq!((&found.code[..], found.bindings.word_count()), (&b"the pixel one"[..], 4));
        assert_eq!(pack.find(7, Stage::Quad).unwrap().bindings.word_count(), 8);
        assert_eq!(&pack.find(3, Stage::Mesh).unwrap().code[..], b"a mesh");
        assert_eq!(&pack.joined(7, Stage::Pixel).unwrap()[..], b"joined");
        assert!(pack.joined(3, Stage::Mesh).is_none() && pack.find(3, Stage::Vertex).is_none());
        assert_eq!(pack.program(3, Stage::Vertex).err().unwrap(), "no finished vertex program 0000000000000003 in the pack");
        assert!(pack.program(4, Stage::Vertex).err().unwrap().contains("that of a pixel program"));
        assert!(pack.program(5, Stage::Vertex).err().unwrap().contains("digest"));
        assert_eq!(pack.programs().count(), 5);
        // Read once, the binding data is the same one for everybody; the code outlives the pack.
        assert!(Arc::ptr_eq(&found.bindings, &pack.find(7, Stage::Pixel).unwrap().bindings));
        drop(pack);
        assert_eq!(&found.code[..], b"the pixel one");
    }

    #[test]
    fn a_program_of_a_folder_runs_in_the_place_of_the_packs() {
        let folder = std::env::temp_dir().join(format!("hustler_pc_render_others_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let code = b"another program of the same bindings";
        std::fs::write(folder.join("0000000000000007.quad-mask-pixel.dxil"), code).unwrap();
        let words = |n| Data::of(PIXEL).with_words(n).written();
        let programs = [(7, 0, 0, words(6), b"the quad one".to_vec()), (7, 2, 0, words(3), b"the pixel one".to_vec())];
        let pack = pack("others", &programs).with_others(Some(folder.clone()));
        let quad = pack.find(7, Stage::Quad).unwrap();
        assert_eq!((&quad.code[..], quad.bindings.word_count()), (&code[..], 8));
        assert_eq!(&pack.find(7, Stage::Pixel).unwrap().code[..], b"the pixel one");
        drop((quad, pack));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_card_with_waves_of_16_gets_the_program_made_for_them() {
        let words = Data::of(PIXEL).with_words(3).written();
        let own = Data::of(PIXEL).with_words(6).written();
        let programs = [
            (7, 2, 0, words.clone(), b"in 32".to_vec()),
            (7, 2, 3, vec![], b"in 16".to_vec()),
            (8, 2, 0, words.clone(), b"in any".to_vec()),
            (9, 2, 0, words, b"in 32".to_vec()),
            (9, 2, 3, own, b"in 16".to_vec()),
        ];
        for (has, seven) in [(false, &b"in 32"[..]), (true, b"in 16")] {
            let pack = pack("narrow", &programs).in_waves_of_16(has);
            let found = pack.find(7, Stage::Pixel).unwrap();
            assert_eq!((&found.code[..], found.bindings.word_count()), (seven, 4));
            assert_eq!(&pack.find(8, Stage::Pixel).unwrap().code[..], b"in any");
            let nine = pack.find(9, Stage::Pixel).unwrap();
            assert_eq!((&nine.code[..], nine.bindings.word_count()), (seven, if has { 8 } else { 4 }));
            assert_eq!(pack.programs().count(), 3);
        }
    }

    #[test]
    fn narrow_compute_with_own_bindings_uses_its_own_face() {
        use super::super::bindings::tests::COMPUTE;
        let usual = Data::of(COMPUTE).with_words(3).written();
        let narrow = Data::of(COMPUTE).with_words(7).written();
        let programs = [(9, 3, 0, usual, b"usual".to_vec()), (9, 3, 3, narrow, b"enginehook".to_vec())];
        let p_off = pack("narrow-own-off", &programs).in_waves_of_16(false);
        let u = p_off.find(9, Stage::Compute).unwrap();
        assert_eq!((&u.code[..], u.bindings.word_count()), (&b"usual"[..], 4));
        let p_on = pack("narrow-own-on", &programs).in_waves_of_16(true);
        let n = p_on.find(9, Stage::Compute).unwrap();
        assert_eq!((&n.code[..], n.bindings.word_count()), (&b"enginehook"[..], 8));
    }

    #[test]
    fn a_file_that_is_no_pack_is_refused() {
        let good = written(&[(1, 2, 0, vec![1, 2], vec![3])]);
        assert_eq!(index(&good).unwrap().len(), 1);
        for n in 0..good.len() {
            assert!(index(&good[..n]).is_err(), "cut at {n}");
        }
        let mut huge = good.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(index(&huge).err().unwrap().contains("4294967295 programs"));
        let mut far = good.clone();
        far[HEAD + 16..HEAD + 24].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(index(&far).err().unwrap().contains("outside"));
        let mut stage = good;
        stage[HEAD + 8] = 5;
        assert!(index(&stage).err().unwrap().contains("stage number 5"));
        assert!(index(&written(&[(1, 2, 0, vec![], vec![]), (1, 2, 0, vec![], vec![])])).err().unwrap().contains("twice"));
        assert!(Pack::open(Path::new(r"C:\there is no such pack")).is_err());
    }

    /// The order the file is written in is not what the search depends on.
    #[test]
    fn a_pack_in_another_order_is_searched_as_well() {
        let programs: Vec<_> = [9u64, 2, 5, 7, 1].iter().map(|&h| (h, 1, 0, Data::of(VERTEX).written(), h.to_le_bytes().to_vec())).collect();
        let pack = pack("order", &programs);
        for h in [9u64, 2, 5, 7, 1] {
            assert_eq!(&pack.find(h, Stage::Vertex).unwrap().code[..], h.to_le_bytes());
        }
    }

    /// (a) Every program of the real pack reads, as a program of its stage, and its code is one whole container.
    #[test]
    #[ignore = "needs the pack of the game's programs"]
    fn every_finished_program_reads() {
        let began = std::time::Instant::now();
        let pack = Pack::open(&real()).unwrap();
        let opened = began.elapsed();
        let mut count = std::collections::BTreeMap::new();
        let mut refused = Vec::new();
        for (hash, stage) in pack.programs() {
            match pack.program(hash, stage) {
                Ok(p) => {
                    let len = u32::from_le_bytes(p.code[24..28].try_into().unwrap()) as usize;
                    assert!(p.code.starts_with(b"DXBC") && len == p.code.len(), "{hash:016x}");
                    *count.entry(stage).or_insert(0) += 1;
                }
                Err(e) => refused.push(e),
            }
        }
        println!("opened in {opened:?}, all read after {:?}: {count:?}; refused: {refused:?}", began.elapsed());
        assert!(refused.is_empty());
        assert_eq!(count.values().sum::<usize>(), pack.programs().count());
    }
}

//! Hand-written programs in the place of translations: a folder of `<hash>.<stage>.dxil` with what they read beside them, as vodka has it
//! (`shaders/replace/README.md` there; after `larp-gpu`, `shader_replace.rs`: `with_views`, `apply`, `without_translation`).
//!
//! They read constants and views through the tables' words, so what they bind is what the translation without anything taken out of the
//! tables binds. One thing only the compiled program says: which words it takes as a view's number and nothing else (`docs/PC_RENDER.md`,
//! "Programs written by hand"). [`reads`](super::reads) has that out of its disassembly, at build time for the programs that are shipped.
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use larp_shader::emit::sites::{SLOT_RTAS, USER_RTAS};
use larp_shader::emit::{self, HostShader, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, StaticSampler, USER_GROUP_BASE, USER_MEMORY_BASE, USER_PROMOTED_SRV_SHIFTS, UserData};
use larp_shader::{Container, FourCC, HwStage, ResourceType, RootType, native_programs};

use super::reads::{self, Reads};

/// Hand-written programs that read vodka's own views at their places in its old renderer's heap: their translations are taken.
const NOT_HERE: [&str; 1] = ["d4f7cbbbf181e452.pixel.dxil"];

/// The pool of triangles' corners (`hustler-pc`, `render/bindings.rs`).
const POOL: u8 = 254;

#[derive(Default)]
pub struct Own {
    code: Vec<u8>,
    reads: Reads,
    /// k, root parameter, word, looks up what it hit.
    views: Vec<(u8, u8, u32, bool)>,
    interface: Option<Vec<Vec<String>>>,
    shift_word: Option<u32>,
    cbvs: Vec<(u8, u8, u32)>,
    srvs: Vec<(u8, u8, u32, u32)>,
    table_srvs: Vec<(u8, u8, u32, u8)>,
    table_uavs: Vec<(u8, u8, u32, u8)>,
}

/// `known`: what the shipped programs read ([`reads::line`]). Only others need a `dxc.exe`.
pub fn open(folder: &Path, known: &str) -> Result<HashMap<(u64, u8), Own>, String> {
    let known: HashMap<&str, Reads> = known.lines().map(|l| reads::parse(l).ok_or_else(|| format!("not what a program reads: `{l}`"))).collect::<Result<_, _>>()?;
    let mut out = HashMap::new();
    for file in std::fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?.filter_map(Result::ok) {
        let path = file.path();
        let name = file.file_name().to_string_lossy().into_owned();
        if NOT_HERE.contains(&&*name) {
            continue;
        }
        let Some((hash, stage)) = name.strip_suffix(".dxil").and_then(|n| n.split_once('.')) else { continue };
        let key = u64::from_str_radix(hash, 16).ok().zip(["", "vertex", "pixel", "compute", "mesh"].iter().position(|s| *s == stage));
        let (hash, stage) = key.ok_or_else(|| format!("{name}: no program's name"))?;
        out.insert((hash, stage as u8), read(&path, &known).map_err(|e| format!("{name}: {e}"))?);
    }
    Ok(out)
}

/// The compiler `DXC` names, else the newest of the Windows SDK.
fn dxc() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return Some(named.into());
    }
    let kits = std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin").ok()?;
    kits.flatten().map(|kit| kit.path().join(r"x64\dxc.exe")).filter(|exe| exe.is_file()).max()
}

/// The lines of the file beside `path` with this ending, in words, without comments.
fn beside(path: &Path, ending: &str) -> Option<Vec<Vec<String>>> {
    let text = std::fs::read_to_string(path.with_extension(ending)).ok()?;
    let words = |l: &str| l.split('#').next().unwrap_or_default().split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    Some(text.lines().map(words).filter(|w| !w.is_empty()).collect())
}

fn number<T: std::str::FromStr>(line: &[String], at: usize) -> Result<T, String> {
    line.get(at).and_then(|w| w.parse().ok()).ok_or_else(|| format!("no number in `{}`", line.join(" ")))
}

/// A view's shape as the binding data has it: DXIL's kinds of resources.
fn shape(line: &[String]) -> Result<u8, String> {
    match line.get(3).map(String::as_str) {
        Some("raw") => Ok(11),
        Some("buf") => Ok(10),
        Some("tex2d") => Ok(2),
        Some("tex2darray") => Ok(7),
        Some("tex3d") => Ok(4),
        Some("cube") => Ok(5),
        Some("cubearray") => Ok(9),
        other => other.and_then(|w| w.parse().ok()).ok_or_else(|| format!("a shape in `{}`", line.join(" "))),
    }
}

fn read(path: &Path, known: &HashMap<&str, Reads>) -> Result<Own, String> {
    let code = std::fs::read(path).map_err(|e| e.to_string())?;
    let reads = match reads::digest(&code).and_then(|d| known.get(&*d)) {
        Some(reads) => reads.clone(),
        None => reads::ask(&dxc().ok_or("not a program that is shipped, and there is no dxc.exe (Windows SDK, or name one in DXC) to ask what it reads")?, path)?,
    };
    if reads.computed != 0 {
        println!("{}: {} words of its tables at places it works out, not told to the renderer", path.display(), reads.computed);
    }
    let mut own = Own { code, reads, interface: beside(path, "interface"), ..Own::default() };
    // (`heap`: it also takes structures out of the view heap, where the engine's own views of them are.)
    for l in beside(path, "views").unwrap_or_default().iter().filter(|l| l[0] != "heap") {
        own.views.push((number(l, 0)?, number(l, 1)?, number(l, 2)?, l.get(3).is_some_and(|w| w == "positions")));
    }
    for l in beside(path, "cbvs").unwrap_or_default() {
        own.cbvs.push((number(&l, 0)?, number(&l, 1)?, number(&l, 2)?));
    }
    for l in beside(path, "srvs").unwrap_or_default() {
        if l[0] == "shift" { own.shift_word = Some(number(&l, 1)?) } else { own.srvs.push((number(&l, 0)?, number(&l, 1)?, number(&l, 2)?, number(&l, 3)?)) }
    }
    for l in beside(path, "tsrvs").unwrap_or_default() {
        if l[0] == "shift" { own.shift_word = Some(number(&l, 1)?) } else { own.table_srvs.push((number(&l, 0)?, number(&l, 1)?, number(&l, 2)?, shape(&l)?)) }
    }
    for l in beside(path, "tuavs").unwrap_or_default() {
        own.table_uavs.push((number(&l, 0)?, number(&l, 1)?, number(&l, 2)?, shape(&l)?));
    }
    Ok(own)
}

impl Own {
    /// It in the place of `container`'s program.
    pub fn host(&self, container: &[u8]) -> Result<HostShader, String> {
        let translated = super::translated(|| emit::with_promote_cbvs_disabled(|| emit::translate(container)));
        let mut s = match (translated, &self.interface) {
            (Ok(s), _) => s,
            (Err(_), Some(lines)) => untranslated(container, lines)?,
            (Err(e), None) => return Err(e),
        };
        s.dxil = self.code.clone();
        // What the translation took out of the tables, or shows otherwise, is not this program's.
        s.root_cbvs.retain(|&b| b < emit::PROMOTED_CBV_BASE);
        s.root_srvs.retain(|&t| t < emit::PROMOTED_SRV_BASE);
        s.root_uavs.retain(|&u| u < emit::PROMOTED_SRV_BASE);
        s.user_data.retain(|u| !matches!(u.root, RootType::Other(USER_PROMOTED_SRV_SHIFTS | USER_MEMORY_BASE)) && !is_structure(u));
        (s.packed_shifts, s.promoted_bundle, s.half_accesses, s.lds_meetings) = (false, 0, 0, [0; 2]);
        s.half_views.clear();
        s.promoted_samplers.clear();
        s.promoted_cbvs = self.cbvs.clone();
        s.promoted_srvs = self.srvs.clone();
        s.promoted_table_srvs = self.table_srvs.clone();
        s.promoted_table_uavs = self.table_uavs.clone();
        let table = |word: u32| s.user_data.iter().find(|u| u.index == word && u.root == RootType::Table).map(|u| u.slot);
        s.slot_views = self.reads.numbers.iter().filter_map(|&(word, entry)| Some((table(word)?, entry))).collect();
        s.root_cbvs.extend(self.cbvs.iter().map(|c| c.0));
        s.root_srvs.extend(self.srvs.iter().map(|c| c.0));
        s.root_srvs.extend([SLOT_TABLES, SLOT_SHIFTS, SLOT_STRIDES].iter().filter(|t| self.reads.binds[0].contains(t)));
        if let Some(index) = self.shift_word {
            s.user_data.push(UserData { index, slot: 0, root: RootType::Other(USER_PROMOTED_SRV_SHIFTS), dword: 0 });
        }
        for &(k, slot, dword, places) in &self.views {
            let index = s.user_data.iter().map(|u| u.index + 1).max().unwrap_or(0);
            s.user_data.push(UserData { index, slot, root: RootType::Other(USER_RTAS + u32::from(k)), dword });
            s.root_srvs.push(SLOT_RTAS + k);
            if places {
                s.root_uavs.push(SLOT_RTAS + k);
            }
        }
        if self.views.iter().any(|v| v.3) {
            s.root_uavs.push(POOL);
        }
        let bound = |binds: &BTreeSet<u8>, all: &[u8]| binds.iter().find(|r| !all.contains(r)).copied();
        match (bound(&self.reads.binds[0], &s.root_srvs), bound(&self.reads.binds[1], &s.root_uavs)) {
            (None, None) => Ok(s),
            (t, u) => Err(format!("the hand-written program binds t{t:?} u{u:?} of space 1, which nothing gives it")),
        }
    }
}

fn is_structure(u: &UserData) -> bool {
    matches!(u.root, RootType::Other(n) if (USER_RTAS..USER_RTAS + 4).contains(&n))
}

fn nothing(stage: HwStage) -> HostShader {
    HostShader {
        stage,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        promoted_cbvs: Vec::new(),
        promoted_srvs: Vec::new(),
        promoted_table_srvs: Vec::new(),
        promoted_bundle: 0,
        promoted_samplers: Vec::new(),
        promoted_table_uavs: Vec::new(),
        raw_uav_shift_base: 0,
        packed_shifts: false,
        direct_tables: false,
    }
}

/// What a program that does not translate binds: the console's layout of its words, and what its `.interface` adds.
fn untranslated(container: &[u8], lines: &[Vec<String>]) -> Result<HostShader, String> {
    let c = Container::parse(container).map_err(|e| e.to_string())?;
    let programs = native_programs(c.part(FourCC::DXIL).ok_or("no DXIL part")?.data).map_err(|e| e.to_string())?;
    let native = programs.first().ok_or("no program")?;
    let mut s = nothing(native.stage);
    for p in &native.layout {
        match p.root {
            RootType::Constants | RootType::Table => {
                for dword in 0..p.sgprs.max(1) {
                    let index = u32::from(p.user_data) + dword;
                    if !s.user_data.iter().any(|u| u.index == index) {
                        s.user_data.push(UserData { index, slot: p.slot, root: p.root, dword });
                    }
                }
            }
            RootType::Descriptor => {
                let list = match native.used.iter().find(|u| u.slot == p.slot && u.root == p.root).map(|u| u.kind) {
                    Some(ResourceType::Cbv) => &mut s.root_cbvs,
                    Some(ResourceType::Srv) => &mut s.root_srvs,
                    Some(ResourceType::Uav) => &mut s.root_uavs,
                    _ => return Err(format!("root descriptor {} is not read", p.slot)),
                };
                if !list.contains(&p.slot) {
                    list.push(p.slot);
                }
            }
            RootType::ImmediateSampler | RootType::ResourceHeap | RootType::SamplerHeap => {}
            RootType::Other(n) => return Err(format!("a layout parameter of kind {n}")),
        }
    }
    for l in lines {
        match l[0].as_str() {
            "user" => s.user_data.push(UserData { index: number(l, 1)?, slot: 0, root: RootType::Other(USER_GROUP_BASE), dword: 0 }),
            // (Whether it binds them the program itself says.)
            "strides" => {}
            "sampler" => {
                let mut words = [0; 4];
                for (word, text) in words.iter_mut().zip(l.iter().skip(2)) {
                    *word = u32::from_str_radix(text, 16).map_err(|e| format!("`{}`: {e}", l.join(" ")))?;
                }
                let mut sampler = StaticSampler::from_words(words);
                if l.get(6).is_some_and(|w| w == "compare") {
                    sampler.filter |= 0x80;
                }
                s.samplers.push(words);
                s.static_samplers.push(sampler);
            }
            _ => return Err(format!("`{}` in its .interface", l.join(" "))),
        }
    }
    s.user_data.sort_by_key(|u| u.index);
    Ok(s)
}

//! Which pictures of the card the title's processor looks at.
//!
//! The title lays many textures that the card writes out in plain rows, as if its processor read them in place, and reads only some. Whether it
//! does is known where it asks for the address: one function turns a texture into the address its processor uses (`0x4FD2940`), another locks a
//! texture and leaves the address in the lock (`0x5121690`). Every reader goes through one of the two, most of them once, when the texture is made.
//! So a texture whose address nobody asked for needs no copy of its rows.
//!
//! That the readers can be told apart by who asks for the address is EngineHook's finding (3.2, `crates/enginehook-adapter/sites/texture.toml` and
//! `src/texture/readback.rs`, GPL-3.0-or-later); nothing of its code is here.
//!
//! `LARP_PC_ROWS_LOOKED`:
//! - `1` / `on` / `true` (default): only textures whose address the processor asked for are copied.
//! - `say`: all are copied, and the log names those nobody asked for.
//! - `0` / `off` / `false`: legacy copy-all (hooks are not installed).
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

const SWITCH: &str = "LARP_PC_ROWS_LOOKED";

/// `sub rsp, 28h; call <the card's address of the texture>`, then: an address inside the title's memory as the processor has it.
const ADDRESS: usize = 0x4FD_2940;
const ADDRESS_ENTRY: [u8; 9] = [0x48, 0x83, 0xEC, 0x28, 0xE8, 0x37, 0x00, 0x00, 0x00];
/// The rest of it: `mov rcx, [first]; cmp rcx, rax; ja; mov rdx, [length]; add rdx, rcx; cmp rdx, rax; ja; add rsp, 28h; ret; sub rax, rcx;
/// add rax, [processor's]; jmp`.
const FIRST_AT: usize = 0x0C;
const LENGTH_AT: usize = 0x18;
const OURS_AT: usize = 0x2F;
/// The function it calls first.
const CARDS: usize = ADDRESS + 9 + 0x37;
/// The lock: `push r15; push r14; push r13; push r12`.
const LOCK: usize = 0x512_1690;
const LOCK_ENTRY: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
/// In what a lock is asked with: the object's record. In the record: what kind it is.
const LOCK_RECORD: usize = 0x30;
const RECORD_KIND: usize = 0x10;
const KIND: u16 = 0x1F80;
const TEXTURE: u16 = 0x980;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    No,
    Say,
    Yes,
}

fn parse_asked(value: Option<&str>) -> Asked {
    let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return Asked::Yes;
    };
    if raw.eq_ignore_ascii_case("0") || raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("false") {
        Asked::No
    } else if raw.eq_ignore_ascii_case("say") {
        Asked::Say
    } else if raw.eq_ignore_ascii_case("1") || raw.eq_ignore_ascii_case("on") || raw.eq_ignore_ascii_case("true") {
        Asked::Yes
    } else {
        Asked::Yes
    }
}

/// Set when the hooks could not be installed: every texture's rows are copied, as before.
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

pub(crate) fn asked() -> Asked {
    static ASKED: OnceLock<Asked> = OnceLock::new();
    if UNAVAILABLE.load(Ordering::Acquire) {
        return Asked::No;
    }
    *ASKED.get_or_init(|| parse_asked(std::env::var(SWITCH).ok().as_deref()))
}

/// Addresses that were asked for, as they were handed out.
#[derive(Default)]
struct Looked(RwLock<BTreeSet<u64>>);

impl Looked {
    /// `true`: it is a new one.
    fn note(&self, address: u64) -> bool {
        if address == 0 || self.0.read().unwrap_or_else(|e| e.into_inner()).contains(&address) {
            return false;
        }
        self.0.write().unwrap_or_else(|e| e.into_inner()).insert(address)
    }

    fn any_in(&self, first: u64, bytes: u64) -> bool {
        let looked = self.0.read().unwrap_or_else(|e| e.into_inner());
        looked.range(first..first.saturating_add(bytes)).next().is_some()
    }
}

static LOOKED: Looked = Looked(RwLock::new(BTreeSet::new()));
/// The module, and the lock as it was.
static BASE: AtomicUsize = AtomicUsize::new(0);
static LOCK_WAS: AtomicUsize = AtomicUsize::new(0);

/// Whether an address in these bytes was asked for. (`title`, `processor`: the same bytes by both names.)
pub(crate) fn looked_at(title: u64, processor: u64, bytes: u64) -> bool {
    LOOKED.any_in(title, bytes) || LOOKED.any_in(processor, bytes)
}

#[cfg(test)]
pub(crate) fn note_for_test(address: u64) {
    LOOKED.note(address);
}

fn inside(address: u64, first: u64, length: u64, processors: u64) -> u64 {
    if first <= address && address < first.wrapping_add(length) { (address - first).wrapping_add(processors) } else { address }
}

extern "system" fn address_of(source: usize, texture: usize) -> u64 {
    let base = BASE.load(Ordering::Acquire);
    // SAFETY: the title's own function and the three words its code names, all compared or found in it before this could run.
    unsafe {
        let cards: extern "system" fn(usize, usize) -> u64 = std::mem::transmute(base + CARDS);
        let word = |at: usize| {
            let at = base + ADDRESS + at;
            let by = (at as *const i32).read_unaligned();
            ((at + 4).wrapping_add_signed(by as isize) as *const u64).read()
        };
        let address = cards(source, texture);
        LOOKED.note(address);
        let answer = inside(address, word(FIRST_AT), word(LENGTH_AT), word(OURS_AT));
        LOOKED.note(answer);
        answer
    }
}

extern "system" fn lock(with: usize) -> usize {
    // SAFETY: the function as it was, with what it was called with, and its own fields of that.
    unsafe {
        let was: extern "system" fn(usize) -> usize = std::mem::transmute(LOCK_WAS.load(Ordering::Acquire));
        let record = ((with + LOCK_RECORD) as *const usize).read();
        let texture = record != 0 && ((record + RECORD_KIND) as *const u16).read() & KIND == TEXTURE;
        let done = was(with);
        if texture {
            LOOKED.note((with as *const u64).read());
        }
        done
    }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    // SAFETY: by contract.
    let done = unsafe { install_hooks(base) };
    if let Err(why) = done {
        // Without the hooks nobody is noted as a reader, so skipping rows would skip all of them: copy all instead.
        UNAVAILABLE.store(true, Ordering::Release);
        tracing::warn!("{why}: the rows of every texture are copied, as before");
    }
    Ok(())
}

/// # Safety
/// See [`super::install`].
unsafe fn install_hooks(base: usize) -> Result<(), String> {
    if asked() == Asked::No {
        return Ok(());
    }
    BASE.store(base, Ordering::Release);
    let at = |what, e| format!("the engine: {what}: {e}");
    // SAFETY: code of the program mapped at `base`, only read.
    let code = unsafe { std::slice::from_raw_parts((base + ADDRESS) as *const u8, OURS_AT) };
    let marks = [(0x09, [0x48, 0x8B, 0x0D]), (0x15, [0x48, 0x8B, 0x15]), (0x2C, [0x48, 0x03, 0x05])];
    if let Some((n, m)) = marks.iter().find(|(n, m)| code[*n..*n + 3] != *m) {
        return Err(format!("the engine: a texture's address for the processor has {:02x?} at +{n:#x}, not {m:02x?}", &code[*n..*n + 3]));
    }
    // SAFETY: by contract; whole functions, compared.
    unsafe {
        larp_loader::detour(base + LOCK, &LOCK_ENTRY, &[], lock as *const () as usize, &LOCK_WAS).map_err(|e| at("its lock", e))?;
        larp_loader::replace(base + ADDRESS, &ADDRESS_ENTRY, address_of as *const () as usize).map_err(|e| at("a texture's address for the processor", e))?;
    }
    tracing::info!("the engine: who reads the card's pictures with the processor is noted ({SWITCH}={:?})", asked());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_counts_as_looked_at_by_any_address_in_it() {
        let looked = Looked::default();
        assert!(looked.note(0x1100) && !looked.note(0x1100) && !looked.note(0));
        assert!(looked.any_in(0x1000, 0x200) && looked.any_in(0x1100, 1));
        assert!(!looked.any_in(0x1000, 0x100) && !looked.any_in(0x1101, 0x1000));
    }

    #[test]
    fn an_address_of_the_titles_memory_becomes_the_processors() {
        assert_eq!(inside(0x5010, 0x5000, 0x100, 0x90_0000), 0x90_0010);
        assert_eq!([0x4fff, 0x5100].map(|a| inside(a, 0x5000, 0x100, 0x90_0000)), [0x4fff, 0x5100]);
    }

    #[test]
    fn switch_defaults_to_yes_and_parses_all_modes() {
        assert_eq!(parse_asked(None), Asked::Yes);
        assert_eq!(parse_asked(Some("")), Asked::Yes);
        assert_eq!(parse_asked(Some(" 1 ")), Asked::Yes);
        assert_eq!(parse_asked(Some("ON")), Asked::Yes);
        assert_eq!(parse_asked(Some("true")), Asked::Yes);
        assert_eq!(parse_asked(Some("say")), Asked::Say);
        assert_eq!(parse_asked(Some(" SAY ")), Asked::Say);
        assert_eq!(parse_asked(Some("0")), Asked::No);
        assert_eq!(parse_asked(Some("off")), Asked::No);
        assert_eq!(parse_asked(Some("FALSE")), Asked::No);
        assert_eq!(parse_asked(Some("unknown")), Asked::Yes);
    }
}

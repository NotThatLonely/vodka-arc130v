//! Self-healing skip for engine compute passes whose outputs nothing reads (`LARP_UNREAD=1|lamps|depth` forces running).
//!
//! Ported from `bloodyguy/bloody-native` (`render/unread.rs`, originally LSN 0.2.2).
//! Watches the concrete output textures of known dead passes (`CS_RTDistantLODLightShadow`,
//! `CS_LODLightShadowUpsample`, `CS_DepthUpscale`). On the first frame every pass runs to learn its
//! output textures; subsequent frames skip the pass only while none of its outputs are referenced by
//! any shader view (`Views::holders`), bindless table slot (`named`), or texture copy (`Tex::asked`).
//! The instant any pass reads an output, the work permanently re-enables itself.
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Mutex, OnceLock};

use super::textures::{Tex, Textures};
use super::views::Views;

/// Maximum tracked output textures per watched work.
const MOST: usize = 8;
/// Maximum bindless persistent slots watched per work before giving up (failing safe to run).
const ROOM: usize = 32;

/// One compute pass belonging to a watched [`Work`].
#[derive(Clone, Copy)]
pub(crate) struct Pass {
    pub(crate) hash: u64,
    /// Table-1 `(slot, entry)` pairs holding output textures written by this pass.
    pub(crate) entries: &'static [(u8, u32)],
    /// `true` on the final pass of a work whose entries cover all outputs that downstream passes could read.
    pub(crate) names_all: bool,
}

struct Work {
    key: &'static str,
    what: &'static str,
    passes: &'static [Pass],
}

const WORKS: [Work; 2] = [
    Work {
        key: "lamps",
        what: "shadows by rays of lights far away",
        passes: &[
            Pass { hash: 0xb0f7_1128_0e29_8008, entries: &[(1, 6)], names_all: false },
            Pass { hash: 0xf802_d53d_2688_5280, entries: &[(1, 6), (1, 1), (1, 2)], names_all: true },
        ],
    },
    Work {
        key: "depth",
        what: "the depth of a frame made as large as the screen",
        passes: &[Pass { hash: 0x53bf_43a0_abcc_da0e, entries: &[(1, 1)], names_all: true }],
    },
];

/// Bitmask of works forced to run by `LARP_UNREAD`.
fn forced_run() -> u32 {
    static FORCED: OnceLock<u32> = OnceLock::new();
    *FORCED.get_or_init(|| {
        let Ok(raw) = std::env::var("LARP_UNREAD") else { return 0 };
        let mut bits = 0u32;
        for tok in raw.split(|c: char| c == ',' || c == '+' || c.is_ascii_whitespace()).filter(|s| !s.is_empty()) {
            match tok.to_ascii_lowercase().as_str() {
                "1" | "on" | "run" | "all" | "true" => return u32::MAX,
                "lamps" => bits |= 1 << 0,
                "depth" => bits |= 1 << 1,
                _ => {}
            }
        }
        bits
    })
}

/// Identifies a watched pass by `(work_index, pass_index)` when `matches(hash)` is true.
#[inline]
pub(crate) fn pass(matches: impl Fn(u64) -> bool) -> Option<(usize, usize)> {
    let forced = forced_run();
    for (w, work) in WORKS.iter().enumerate() {
        if forced & (1 << w) != 0 {
            continue;
        }
        for (p, pass) in work.passes.iter().enumerate() {
            if matches(pass.hash) {
                return Some((w, p));
            }
        }
    }
    None
}

#[inline]
pub(crate) fn entries(which: (usize, usize)) -> &'static [(u8, u32)] {
    WORKS[which.0].passes[which.1].entries
}

#[inline]
pub(crate) fn names_all(which: (usize, usize)) -> bool {
    WORKS[which.0].passes[which.1].names_all
}

type Picture = (usize, u32);

struct Watch {
    pictures: Vec<Picture>,
    since: u64,
    read: bool,
    decided: (u64, bool),
    said: bool,
}

impl Watch {
    const fn new() -> Watch {
        Watch { pictures: Vec::new(), since: 0, read: false, decided: (0, false), said: false }
    }
}

static WATCH: [Mutex<Watch>; WORKS.len()] = [Mutex::new(Watch::new()), Mutex::new(Watch::new())];
static SLOTS: [[AtomicU32; ROOM]; WORKS.len()] = [
    [const { AtomicU32::new(u32::MAX) }; ROOM],
    [const { AtomicU32::new(u32::MAX) }; ROOM],
];
static SHOWN: [AtomicU32; WORKS.len()] = [const { AtomicU32::new(0) }; WORKS.len()];
static BITS: AtomicU64 = AtomicU64::new(0);
static NAMED: [AtomicU64; WORKS.len()] = [const { AtomicU64::new(0) }; WORKS.len()];

/// Whether any work currently has persistent bindless slots under observation.
#[inline]
pub(crate) fn looks() -> bool {
    BITS.load(Relaxed) != 0
}

#[inline]
pub(crate) fn looks_for(which: usize) -> bool {
    SHOWN[which].load(Relaxed) != 0
}

/// Records that a shader table referenced persistent `slot` during frame `frame()`.
#[inline]
pub(crate) fn named(slot: u32, frame: impl Fn() -> u64) {
    let bits = BITS.load(Relaxed);
    if bits == 0 || bits & (1u64 << (slot & 63)) == 0 {
        return;
    }
    let mut now = None;
    for (w, slots) in SLOTS.iter().enumerate() {
        let count = SHOWN[w].load(Acquire) as usize;
        for s in &slots[..count.min(ROOM)] {
            if s.load(Relaxed) == slot {
                let f = *now.get_or_insert_with(|| frame());
                NAMED[w].fetch_max(f, Release);
                break;
            }
        }
    }
}

/// Updates the set of persistent slots watched for `which`. Fails closed (permanently runs) if `slots.len() > ROOM`.
pub(crate) fn look_for(which: usize, slots: &[u32]) {
    if slots.len() > ROOM {
        let mut w = WATCH[which].lock().unwrap_or_else(|e| e.into_inner());
        if !w.read {
            w.read = true;
            tracing::warn!(
                "PC renderer: {} ({}) held in {} slots (> {ROOM}); running it from now on",
                WORKS[which].what,
                WORKS[which].key,
                slots.len()
            );
        }
        drop(w);
        set_slots(which, &[]);
        return;
    }
    set_slots(which, slots);
}

fn set_slots(which: usize, slots: &[u32]) {
    for (i, &s) in slots.iter().enumerate() {
        SLOTS[which][i].store(s, Relaxed);
    }
    for s in &SLOTS[which][slots.len()..] {
        s.store(u32::MAX, Relaxed);
    }
    SHOWN[which].store(slots.len() as u32, Release);
    let mut bits = 0u64;
    for (w, arr) in SLOTS.iter().enumerate() {
        let count = SHOWN[w].load(Acquire) as usize;
        for s in &arr[..count.min(ROOM)] {
            let v = s.load(Relaxed);
            if v != u32::MAX {
                bits |= 1u64 << (v & 63);
            }
        }
    }
    BITS.store(bits, Release);
}

/// Decides whether pass `(which, pass_idx)` should be skipped in `frame`.
/// Returns `true` when every tracked output is still live and unread since the last skip; `false` otherwise.
pub(crate) fn leaves_out(
    which: (usize, usize),
    frame: u64,
    its: &[(usize, Arc<Tex>)],
    textures: &Textures,
    views: &Views,
) -> bool {
    let (w_idx, _) = which;
    if forced_run() & (1 << w_idx) != 0 {
        return false;
    }
    let mut w = WATCH[w_idx].lock().unwrap_or_else(|e| e.into_inner());
    if w.read {
        return false;
    }
    if frame != 0 && w.decided.0 == frame {
        // Keep all passes of a multi-pass work synchronized within the same frame.
        if !w.decided.1 {
            record_pictures(&mut w.pictures, its);
        }
        return w.decided.1;
    }
    // First observation (or reset after a texture died): run once to learn outputs.
    if w.pictures.is_empty() {
        record_pictures(&mut w.pictures, its);
        w.since = 0;
        w.decided = (frame, false);
        return false;
    }
    let mut last = NAMED[w_idx].load(Acquire);
    let mut all_alive = true;
    for &(obj, id) in &w.pictures {
        let Some(tex) = textures.known(obj, id) else {
            all_alive = false;
            break;
        };
        let (_, view_last) = views.holders(&tex);
        last = last.max(view_last).max(tex.asked());
    }
    if !all_alive {
        w.pictures.clear();
        record_pictures(&mut w.pictures, its);
        w.since = 0;
        w.decided = (frame, false);
        return false;
    }
    if w.since != 0 && last > w.since {
        w.read = true;
        w.decided = (frame, false);
        tracing::info!(
            "PC renderer: {} ({}) was read on frame {last} (skipped since {}); running it from now on",
            WORKS[w_idx].what,
            WORKS[w_idx].key,
            w.since
        );
        return false;
    }
    if w.since == 0 {
        w.since = frame.max(1);
    }
    if !w.said {
        w.said = true;
        tracing::info!(
            "PC renderer: skipping unread {} ({}, {} output textures; LARP_UNREAD={} forces it)",
            WORKS[w_idx].what,
            WORKS[w_idx].key,
            w.pictures.len(),
            WORKS[w_idx].key
        );
    }
    w.decided = (frame, true);
    true
}

fn record_pictures(dst: &mut Vec<Picture>, its: &[(usize, Arc<Tex>)]) {
    for &(obj, ref tex) in its {
        let p = (obj, tex.id);
        if !dst.contains(&p) && dst.len() < MOST {
            dst.push(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_lookup_matches_known_hashes() {
        assert_eq!(pass(|h| h == 0xb0f7_1128_0e29_8008), Some((0, 0)));
        assert_eq!(pass(|h| h == 0xf802_d53d_2688_5280), Some((0, 1)));
        assert_eq!(pass(|h| h == 0x53bf_43a0_abcc_da0e), Some((1, 0)));
        assert_eq!(pass(|h| h == 0x1234_5678_9abc_def0), None);
    }

    #[test]
    fn bindless_slot_watch_tracks_named_frame() {
        set_slots(1, &[42, 130]);
        assert!(looks());
        assert!(looks_for(1));
        named(99, || 500);
        assert_eq!(NAMED[1].load(Acquire), 0);
        named(130, || 777);
        assert_eq!(NAMED[1].load(Acquire), 777);
        set_slots(1, &[]);
        NAMED[1].store(0, Release);
        assert!(!looks_for(1));
    }
}

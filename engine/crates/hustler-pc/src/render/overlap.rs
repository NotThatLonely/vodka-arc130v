//! Indirect-dispatch overlap control for Intel graphics queues (`LARP_DISPATCH_OVERLAP`).
//!
//! Intel's graphics queue serializes plain `Dispatch` calls even without a barrier between them,
//! whereas single-dispatch `ExecuteIndirect` calls can execute concurrently when independent.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::{ID3D12CommandSignature, ID3D12GraphicsCommandList7, ID3D12Resource};

use crate::engine::order::{SKINNING_PHASE, current_phase};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    Skinning,
    Safe,
    All,
}

fn parse_mode(dispatch_overlap: Option<&str>, legacy_overlap: Option<&str>, is_intel: bool) -> Mode {
    if let Some(raw) = dispatch_overlap.map(str::trim).filter(|s| !s.is_empty()) {
        match raw.to_ascii_lowercase().as_str() {
            "off" | "0" | "false" => return Mode::Off,
            "skinning" => return Mode::Skinning,
            "safe" => return Mode::Safe,
            "all" | "1" | "true" => return Mode::All,
            _ => tracing::warn!(value = raw, "PC renderer: unknown LARP_DISPATCH_OVERLAP value; falling back"),
        }
    }
    if let Some(raw) = legacy_overlap.map(str::trim).filter(|s| !s.is_empty()) {
        match raw.to_ascii_lowercase().as_str() {
            "0" | "false" | "off" => return Mode::Off,
            "1" | "true" | "on" => return Mode::All,
            _ => {}
        }
    }
    if is_intel { Mode::All } else { Mode::Off }
}

/// Configured dispatch overlap policy for this process.
pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let dispatch = std::env::var("LARP_DISPATCH_OVERLAP").ok();
        let legacy = std::env::var("LARP_PC_RENDER_OVERLAP").ok();
        let m = parse_mode(dispatch.as_deref(), legacy.as_deref(), super::card::intel());
        tracing::info!(mode = ?m, "PC renderer: dispatch overlap mode (LARP_DISPATCH_OVERLAP)");
        m
    })
}

pub(crate) fn wanted_safe_for(mode: Mode, phase: u32, disjoint: bool) -> bool {
    match mode {
        Mode::Off => false,
        Mode::Skinning => phase == SKINNING_PHASE,
        Mode::Safe => disjoint,
        Mode::All => true,
    }
}

/// Whether an engine compute dispatch should run via [`execute`] so Intel's graphics queue can overlap it.
#[inline]
pub(crate) fn wanted_safe(disjoint: bool) -> bool {
    wanted_safe_for(mode(), current_phase(), disjoint)
}

pub(crate) fn wanted_independent_for(mode: Mode) -> bool {
    matches!(mode, Mode::Safe | Mode::All)
}

/// Whether known-independent internal dispatches (such as BVH unpacking/positions) should overlap.
#[inline]
pub(crate) fn wanted_independent() -> bool {
    wanted_independent_for(mode())
}

/// Records `groups` as a single indirect dispatch in `list`.
///
/// # Safety
/// `list` must be open; `to` must point to 12 writable bytes at `at` inside `resource`,
/// which remains live until `list` finishes on the card.
#[inline]
pub(crate) unsafe fn execute(
    list: &ID3D12GraphicsCommandList7,
    signature: &ID3D12CommandSignature,
    resource: &ID3D12Resource,
    at: u64,
    to: *mut u32,
    groups: [u32; 3],
) {
    // SAFETY: caller guarantees `to` points to 12 writable bytes at `at` inside live `resource`.
    unsafe {
        to.cast::<[u32; 3]>().write(groups);
        list.ExecuteIndirect(signature, 1, resource, at, None, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing_prefers_new_var_then_legacy_then_vendor_default() {
        assert_eq!(parse_mode(None, None, true), Mode::All);
        assert_eq!(parse_mode(None, None, false), Mode::Off);
        assert_eq!(parse_mode(None, Some("0"), true), Mode::Off);
        assert_eq!(parse_mode(None, Some("1"), false), Mode::All);
        assert_eq!(parse_mode(Some("safe"), Some("0"), false), Mode::Safe);
        assert_eq!(parse_mode(Some("SKINNING"), Some("1"), true), Mode::Skinning);
        assert_eq!(parse_mode(Some("off"), Some("1"), true), Mode::Off);
        assert_eq!(parse_mode(Some("all"), Some("0"), false), Mode::All);
        assert_eq!(parse_mode(Some("bogus"), Some("0"), true), Mode::Off);
    }

    #[test]
    fn mode_gates_engine_and_independent_dispatches() {
        assert!(!wanted_safe_for(Mode::Off, SKINNING_PHASE, true));
        assert!(!wanted_safe_for(Mode::Skinning, 1, true));
        assert!(wanted_safe_for(Mode::Skinning, SKINNING_PHASE, false));
        assert!(!wanted_safe_for(Mode::Safe, SKINNING_PHASE, false));
        assert!(wanted_safe_for(Mode::Safe, 1, true));
        assert!(wanted_safe_for(Mode::All, 1, false));

        assert!(!wanted_independent_for(Mode::Off));
        assert!(!wanted_independent_for(Mode::Skinning));
        assert!(wanted_independent_for(Mode::Safe));
        assert!(wanted_independent_for(Mode::All));
    }
}

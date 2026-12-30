//! Where a frame of the engine's begins, for Reflex and frame generation ([`crate::render::reflex`]). (From Hustler V1: GPL-3.0.)
use larp_game::hooks::Hooks;

use crate::render::{reflex, streamline};

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize, hooks: &Hooks) -> Result<(), String> {
    if !streamline::reflex_ready() {
        return Ok(());
    }
    let tick = super::known(hooks.ingame_tick, "the game's tick")?;
    let post = super::known(hooks.post_frame_token, "the render thread's beginning of a frame")?;
    // SAFETY: the caller's; both have these signatures.
    unsafe {
        super::before(base, &tick, reflex::tick as *const () as usize, &reflex::TICKS, "the game's tick")?;
        super::before(base, &post, reflex::posted as *const () as usize, &reflex::POSTS, "the beginning of a frame")
    }
}

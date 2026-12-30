//! Holds [`GOAL`] frames a second by how much of the picture the engine draws (`upscaler_mode = dynamic`, with XeSS).
//!
//! The title knows no drawn size that changes from frame to frame: its textures are as large as what it draws, and it only asks its upscaler for that
//! size in its "frame reset", which makes all of them anew ([`super::xess::render_size`]) and stands still for about a second. So the size has few
//! steps. It goes to a smaller one when frames have taken too long for a while, and to a finer one only where the pause does not hurt: in a menu, on
//! the map or while the title loads.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

/// Of the width and height, from the finest on.
const STEPS: [f32; 3] = [0.5, 0.42, 1.0 / 3.0];
/// Where it begins: "performance".
const FIRST: usize = 0;
/// shortcut: always 30, make it an option when somebody wants to hold 40 or 60.
const GOAL: f32 = 30.0;
/// A stretch of frames that is looked at as one.
const STRETCH: Duration = Duration::from_secs(2);
/// So many stretches in a row must be too slow, or have time to spare.
const SLOW: u32 = 4;
const SPARE: u32 = 5;
/// Too slow is what takes so much longer than it should: one frame of thirty is not worth the pause.
const TOO_LONG: f32 = 1.02;
/// Frames after a change that say nothing: the pictures of before are gone, and light gathers again.
const SETTLES: Duration = Duration::from_secs(2);
/// The same after a menu or a loading screen: the title still fetches the place.
const LOADS: Duration = Duration::from_secs(10);
/// So long without the world on the screen is a menu or a loading screen, not a cut.
const HIDDEN: Duration = Duration::from_secs(1);
/// A frame that took so long waited for something else than the card.
const STALL: Duration = Duration::from_millis(150);
/// What a smaller step leaves of a frame's time until it was seen.
const GUESS: f32 = 0.88;
/// If a smaller step leaves more than this, the card is not what holds the frames up, and the picture may as well be fine ...
const NOTHING: f32 = 0.97;
/// ... for so many stretches.
const RESTS: u32 = 60;

/// It is wanted ([`ask`]).
static ON: AtomicBool = AtomicBool::new(false);
/// The title's byte that asks for its frame reset.
static RESET: AtomicUsize = AtomicUsize::new(0);
/// Microseconds the pace has slept since a frame was shown.
static SLEPT: AtomicU32 = AtomicU32::new(0);
static HOLD: Mutex<Hold> = Mutex::new(Hold::new());

struct Hold {
    step: usize,
    /// Still to pass before frames count again.
    settles: Duration,
    /// Of this stretch: how long it is, its frames, and what they took without the sleep.
    long: Duration,
    frames: u32,
    work: Duration,
    slow: u32,
    spare: u32,
    rests: u32,
    /// A finer step would do: at the next moment nobody sees it.
    up: bool,
    /// How long the world has not been on the screen.
    hidden: Duration,
    /// What a frame took before the last step to a smaller size, until its gain is known.
    before: Option<f32>,
    /// What the smaller step leaves of a frame's time, for each step but the last.
    leaves: [f32; STEPS.len() - 1],
}

impl Hold {
    const fn new() -> Hold {
        Hold {
            step: FIRST,
            settles: LOADS,
            long: Duration::ZERO,
            frames: 0,
            work: Duration::ZERO,
            slow: 0,
            spare: 0,
            rests: 0,
            up: false,
            hidden: Duration::ZERO,
            before: None,
            leaves: [GUESS; STEPS.len() - 1],
        }
    }

    fn go(&mut self, step: usize) -> Option<usize> {
        (self.step, self.settles, self.slow, self.spare, self.up) = (step, SETTLES, 0, 0, false);
        Some(step)
    }

    /// A frame without the world. The step to go to, if it is to be another.
    fn elsewhere(&mut self, took: Duration) -> Option<usize> {
        self.hidden += took;
        if self.hidden < HIDDEN {
            return None;
        }
        let to = if self.up { self.go(self.step - 1) } else { None };
        // (What was counted is of another place.)
        (self.settles, self.before) = (LOADS, None);
        (self.long, self.frames, self.work, self.slow, self.spare) = (Duration::ZERO, 0, Duration::ZERO, 0, 0);
        to
    }

    /// A frame took so long, `slept` of it for the player's limit. The step to go to, if it is to be another.
    fn frame(&mut self, took: Duration, slept: Duration) -> Option<usize> {
        self.hidden = Duration::ZERO;
        if took > STALL {
            return None;
        }
        if !self.settles.is_zero() {
            self.settles = self.settles.saturating_sub(took);
            return None;
        }
        self.long += took;
        self.frames += 1;
        self.work += took.saturating_sub(slept);
        if self.long < STRETCH {
            return None;
        }
        let one = self.work.as_secs_f32() * 1000.0 / self.frames as f32;
        (self.long, self.frames, self.work) = (Duration::ZERO, 0, Duration::ZERO);
        self.stretch(one)
    }

    /// Milliseconds of a frame in the stretch that is over.
    fn stretch(&mut self, one: f32) -> Option<usize> {
        let goal = 1000.0 / GOAL;
        if let Some(before) = self.before.take() {
            let left = one / before;
            // (Another place by now, or nothing: it is not learned from.)
            if left > NOTHING {
                self.rests = RESTS;
                self.up = true;
                return None;
            }
            self.leaves[self.step - 1] = left.max(0.7);
        }
        self.rests = self.rests.saturating_sub(1);
        self.slow = if one > goal * TOO_LONG { self.slow + 1 } else { 0 };
        let finer = self.step.checked_sub(1).map(|to| (to, one / self.leaves[to]));
        self.spare = if finer.is_some_and(|(_, then)| then < goal * 0.95) { self.spare + 1 } else { 0 };
        if self.slow >= SLOW && self.step + 1 < STEPS.len() && self.rests == 0 {
            self.before = Some(one);
            return self.go(self.step + 1);
        }
        // (Not taken back by a slow stretch that is too short to count.)
        self.up = (self.up && (self.slow < SLOW || self.rests > 0)) || self.spare >= SPARE;
        None
    }
}

/// The part it begins with.
pub(crate) const BEGINS: f32 = STEPS[FIRST];

/// The player wants this part of the width and height drawn; none: what holds the rate.
pub(crate) fn ask(scale: Option<f32>) {
    ON.store(scale.is_none(), Relaxed);
    *HOLD.lock().unwrap_or_else(|e| e.into_inner()) = Hold::new();
    if super::xess::answers() {
        draw(scale.unwrap_or(BEGINS));
    }
}

/// The engine draws so much from its next frame on.
fn draw(scale: f32) {
    super::xess::draws(scale);
    let reset = RESET.load(Relaxed);
    if reset != 0 {
        // SAFETY: a byte of the title's data, which its own function sets to 1 just so, from any thread.
        unsafe { (reset as *mut u8).write_volatile(1) };
    }
}

/// Where the title's byte is.
pub(crate) fn resets_by(byte: usize) {
    RESET.store(byte, Relaxed);
}

/// The pace slept.
pub(super) fn slept(time: Duration) {
    SLEPT.fetch_add(time.as_micros() as u32, Relaxed);
}

/// A frame was shown, with the world on it or not, which took so long.
pub(super) fn shown(took: Duration, world: bool) {
    let slept = Duration::from_micros(SLEPT.swap(0, Relaxed).into());
    if !ON.load(Relaxed) || !super::xess::answers() {
        return;
    }
    let mut hold = HOLD.lock().unwrap_or_else(|e| e.into_inner());
    let to = if world { hold.frame(took, slept) } else { hold.elsewhere(took) };
    drop(hold);
    if let Some(to) = to {
        tracing::info!("PC renderer: to hold {GOAL} frames a second the engine draws {} of the width and height from here on", STEPS[to]);
        draw(STEPS[to]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card that takes `fixed` milliseconds and `whole` more for a picture drawn whole; what is shown in `seconds`, at 30 at the most if `capped`.
    fn play(hold: &mut Hold, fixed: f32, whole: f32, seconds: f32, capped: bool) -> Vec<usize> {
        let (mut gone, mut steps) = (0.0, Vec::new());
        while gone < seconds * 1000.0 {
            let work = fixed + whole * STEPS[hold.step].powi(2);
            let took = if capped { work.max(1000.0 / 30.0) } else { work };
            let ms = |v: f32| Duration::from_secs_f32(v / 1000.0);
            steps.extend(hold.frame(ms(took), ms(took - work)));
            gone += took;
        }
        steps
    }

    fn menu(hold: &mut Hold, seconds: u64) -> Vec<usize> {
        (0..seconds * 10).filter_map(|_| hold.elsewhere(Duration::from_millis(100))).collect()
    }

    #[test]
    fn a_slow_place_is_drawn_smaller_and_a_quick_one_finer_where_nobody_sees_it() {
        for capped in [false, true] {
            let mut hold = Hold::new();
            // Not while the title still loads.
            assert_eq!(play(&mut hold, 24.5, 46.0, 16.0, capped), []);
            // 36 ms at a half, 32.6 one step down: it stays there, and a menu changes nothing.
            assert_eq!(play(&mut hold, 24.5, 46.0, 60.0, capped), [1]);
            assert_eq!(menu(&mut hold, 5), []);
            // A quiet place: finer again, but not in play, and not for a cut.
            assert_eq!(play(&mut hold, 12.0, 46.0, 120.0, capped), []);
            assert_eq!(hold.elsewhere(Duration::from_millis(500)), None);
            assert_eq!(play(&mut hold, 12.0, 46.0, 1.0, capped), []);
            assert_eq!(menu(&mut hold, 5), [0]);
            assert_eq!(menu(&mut hold, 5), []);
        }
    }

    #[test]
    fn what_smaller_pictures_do_not_help_gets_its_size_back() {
        // (The processor takes 40 ms, whatever is drawn.)
        let mut hold = Hold::new();
        assert_eq!(play(&mut hold, 40.0, 0.5, 100.0, false), [1]);
        assert_eq!(menu(&mut hold, 5), [0]);
    }

    #[test]
    fn a_stall_changes_nothing_and_no_size_goes_to_and_fro() {
        let mut hold = Hold::new();
        assert!((0..100).all(|_| hold.frame(Duration::from_millis(400), Duration::ZERO).is_none()));
        for fixed in [18.0, 20.0, 22.0, 24.0, 26.0, 28.0] {
            let mut hold = Hold::new();
            // The same place all along, with a look at the map each minute.
            let steps: Vec<_> = (0..10).flat_map(|_| [play(&mut hold, fixed, 46.0, 60.0, true), menu(&mut hold, 3)].concat()).collect();
            assert!(steps.len() <= 3, "{fixed}: {steps:?}");
        }
    }
}

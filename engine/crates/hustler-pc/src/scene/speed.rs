//! Game speed: the title's own time run faster, live, from the F10 menu (`game_speed`, `auto_speed`).
//!
//! Why: when the real frame rate is low (10 to 15 a second) and frame generation fills in the pictures, the title's simulation steps by a time that
//! is capped per frame, so a game that really runs at 12 frames a second goes by in slow motion. The title has a script native for the speed of its
//! time (`SET_TIME_SCALE`, [`super::world::World::time_scale`]); this module calls it on the title's own script tick, once for each new frame.
//!
//! * Manual: the speed the slider says (1.0 to 3.0).
//! * Auto: how long the title's frames really take (between two ticks) is measured against the step the title simulates (`frame_dt`). The speed is
//!   raised until the two agree, never above what the slider says and never below 1. If the title's step turns out not to follow the speed (it is
//!   read before the speed is applied), the speed is taken from the ratio of the two directly.
//!
//! Nothing here touches a shader or the prepared pack. With the speed at 1 and auto off the title is never called.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::world::World;

/// The speed the slider says, as the bits of an `f32`; with auto on, the most auto may use.
static MOST: AtomicU32 = AtomicU32::new(0x3F80_0000);
static AUTO: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<State> = Mutex::new(State::new());

/// The slider moved (none: the title's own speed, 1).
pub fn most(asked: Option<f32>) {
    let speed = asked.filter(|s| s.is_finite()).unwrap_or(1.0).clamp(1.0, MOST_OF_ALL);
    MOST.store(speed.to_bits(), Relaxed);
}

/// Auto was switched.
pub fn auto(on: bool) {
    AUTO.store(on, Relaxed);
}

/// The highest speed there is.
const MOST_OF_ALL: f32 = 3.0;
/// A frame longer than this is a load or a pause, not a rate to follow; one shorter than this is a count that went wrong.
const REAL: std::ops::RangeInclusive<f32> = 0.004..=0.5;
/// How much of the way to the wanted speed each frame goes.
const EASE: f32 = 0.08;
/// Frames the speed stays put before the title's step is looked at again to see whether it followed.
const DWELL: u32 = 60;
/// The speed is told to the title again after so many frames (a script of its own may have set another).
const AGAIN: u32 = 120;
/// How often the log hears of it.
const SAID: Duration = Duration::from_secs(10);

/// What auto knows.
struct Auto {
    scale: f32,
    /// Smoothed: how long a frame really took, and the step the title simulated, in seconds.
    real: f32,
    game: f32,
    /// Whether the title's step is that after the speed (it grows with the speed), until it is seen not to.
    follows: bool,
    /// The speed and step when the speed last settled, to see what the step did when it moved.
    mark: Option<(f32, f32)>,
    frames: u32,
}

impl Auto {
    const fn new() -> Auto {
        Auto { scale: 1.0, real: 0.0, game: 0.0, follows: true, mark: None, frames: 0 }
    }

    /// One frame: how long it really took, the step the title simulated; the speed to run at, at most `most`.
    fn step(&mut self, real: f32, game: f32, most: f32) -> f32 {
        if !REAL.contains(&real) || !game.is_finite() || game <= 0.0 || game > 1.0 {
            return self.scale.min(most);
        }
        let smooth = |old: f32, new: f32| if old == 0.0 { new } else { old + 0.1 * (new - old) };
        self.real = smooth(self.real, real);
        self.game = smooth(self.game, game);
        self.frames += 1;
        // The speed that makes the title's time go as fast as the clock: what a frame's step would be at 1, against what it really took.
        let base = if self.follows { self.game / self.scale } else { self.game };
        let wanted = (self.real / base).clamp(1.0, most);
        // (A step too close to the real time is nothing to speed up.)
        let wanted = if wanted < 1.03 { 1.0 } else { wanted };
        self.scale += EASE * (wanted - self.scale);
        self.scale = self.scale.clamp(1.0, most);
        self.look();
        self.scale
    }

    /// Whether the title's step moved with the speed: when the speed has changed by a fifth since the mark, the step must have changed by
    /// a third of that or more, else it is read before the speed.
    fn look(&mut self) {
        let Some((speed, game)) = self.mark else {
            self.mark = Some((self.scale, self.game));
            self.frames = 0;
            return;
        };
        if self.frames < DWELL {
            return;
        }
        let moved = self.scale / speed;
        if (moved - 1.0).abs() >= 0.2 {
            let grew = self.game / game;
            self.follows = (grew - 1.0).abs() >= 0.33 * (moved - 1.0).abs();
            self.mark = Some((self.scale, self.game));
            self.frames = 0;
        } else if self.frames > 10 * DWELL {
            self.mark = Some((self.scale, self.game));
            self.frames = 0;
        }
    }
}

struct State {
    /// The frame number and the time of the last tick.
    last: Option<(u32, Instant)>,
    auto: Auto,
    /// What the title was told last, and how many frames ago.
    told: f32,
    since: u32,
    said: Option<Instant>,
}

impl State {
    const fn new() -> State {
        State { last: None, auto: Auto::new(), told: 1.0, since: 0, said: None }
    }
}

/// One tick of the title's script thread, on a new frame `frame`; `in_world`: the player's ped is there.
pub(super) fn tick(frame: u32, in_world: bool, world: &dyn World) {
    let Ok(mut st) = STATE.try_lock() else { return };
    let now = Instant::now();
    let real = st.last.replace((frame, now)).and_then(|(then, at)| {
        let frames = frame.wrapping_sub(then);
        (frames > 0 && frames < 8).then(|| now.saturating_duration_since(at).as_secs_f32() / frames as f32)
    });
    let most = f32::from_bits(MOST.load(Relaxed));
    let auto = AUTO.load(Relaxed);
    let game = world.frame_dt();
    let want = match (in_world, auto) {
        (false, _) => 1.0,
        (true, false) => most,
        (true, true) => match (real, game) {
            (Some(real), Some(game)) => st.auto.step(real, game, most),
            _ => st.auto.scale.min(most),
        },
    };
    if !auto {
        st.auto = Auto::new();
    }
    // (Hundredths: the title is not told of every wobble.)
    let want = (want * 100.0).round() / 100.0;
    st.since = st.since.saturating_add(1);
    let changed = (want - st.told).abs() >= 0.01;
    if changed || (want != 1.0 && st.since >= AGAIN) {
        world.time_scale(want);
        st.told = want;
        st.since = 0;
    }
    if want != 1.0 && st.said.is_none_or(|at| now.saturating_duration_since(at) >= SAID) {
        st.said = Some(now);
        tracing::info!(
            speed = want,
            auto,
            real_ms = real.map(|r| r * 1000.0),
            step_ms = game.map(|g| g * 1000.0),
            follows = st.auto.follows,
            "game speed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A title whose frames are capped at `cap` seconds of its time: at a real `real` seconds a frame, with the step before or after the speed.
    fn run(real: f32, cap: f32, after: bool, most: f32) -> f32 {
        let mut auto = Auto::new();
        let mut scale = 1.0;
        for _ in 0..1500 {
            let game = if after { (cap * scale).min(real * scale) } else { cap.min(real) };
            scale = auto.step(real, game, most);
        }
        scale
    }

    #[test]
    fn slow_motion_is_made_up_for() {
        // 12 real frames a second against a cap of 1/30 of a second: 2.5 times.
        for after in [true, false] {
            let s = run(1.0 / 12.0, 1.0 / 30.0, after, 3.0);
            assert!((s - 2.5).abs() < 0.1, "after={after}: {s}");
        }
    }

    #[test]
    fn it_never_passes_what_the_slider_says() {
        for after in [true, false] {
            assert!(run(1.0 / 8.0, 1.0 / 30.0, after, 2.0) <= 2.0 + 1e-4);
        }
    }

    #[test]
    fn a_game_not_in_slow_motion_stays_at_one() {
        for after in [true, false] {
            let s = run(1.0 / 30.0, 1.0 / 30.0, after, 3.0);
            assert!((s - 1.0).abs() < 0.01, "after={after}: {s}");
        }
    }

    #[test]
    fn loads_and_pauses_are_not_followed() {
        let mut auto = Auto::new();
        assert_eq!(auto.step(2.0, 0.033, 3.0), 1.0);
        assert_eq!(auto.step(0.0, 0.033, 3.0), 1.0);
        assert_eq!(auto.step(0.08, 0.0, 3.0), 1.0);
    }
}

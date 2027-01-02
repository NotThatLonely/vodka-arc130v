//! When the engine's frames begin and its pictures may be shown (`docs/PC_RENDER.md`, "Pace").
//!
//! The engine tells its device how long a frame is to be and then waits for events: the beginning of the next frame, which it only looks at and
//! goes on without, and the turn of the screen's picture, for which it does wait before each present. That holds it to its rate. Here one clock
//! stands for all of them. It ticks once in the length of a frame, counted from its start, so that being late once does not add up; and an event
//! happens once a tick, so no two waits for the same one end on one tick.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// What a wait of the engine's is for: that one counts its frames.
const FRAME: u32 = 0;
/// The engine begins its frame although the wait's time was up.
const BEGINS_ANYWAY: u32 = 2;
/// The shortest frame the engine asks for.
const SIXTIETH: Duration = Duration::from_micros(16_667);
/// Windows wakes a thread somewhat late: the end of a wait is not slept.
const AWAKE: Duration = Duration::from_micros(1500);

/// How long a frame is when the engine asks for `asked` and the player wants at most `cap` of them a second. The engine's own settings end at 60,
/// so what is as short as that is as short as the player likes; what it wants longer (a film of 30 pictures a second) stays so.
fn length(asked: Duration, cap: Option<u32>) -> Duration {
    match cap.filter(|&c| c > 0).map(|c| Duration::from_secs(1) / c) {
        Some(least) if asked > SIXTIETH => asked.max(least),
        Some(least) => least,
        None => asked,
    }
}

/// `LARP_PC_EVEN_PACE=1`: frames are shown at the length the card usually needs (its mean and its usual spread), so that a frame that is done early waits
/// for its tick and the pictures come evenly. The rate is then a little below the card's best, by about that spread.
fn even() -> bool {
    static EVEN: OnceLock<bool> = OnceLock::new();
    *EVEN.get_or_init(|| std::env::var("LARP_PC_EVEN_PACE").is_ok_and(|v| v.trim() == "1"))
}

/// Frames that say nothing: fewer than this many seen, or a single one longer than [`LONGEST`] (a load, a menu, a stall).
const SEEN: u32 = 60;
const LONGEST: Duration = Duration::from_millis(400);
/// The weight of one frame in the mean and the spread.
const WEIGHT: f64 = 0.02;
/// The length changes only by this much of itself, and not sooner than [`HOLDS`] after the last change: a new length restarts the clock.
const STEP: f64 = 0.10;
const HOLDS: Duration = Duration::from_secs(2);

/// What the engine's frames take lately, without what the pace slept.
struct Smooth {
    /// The begin of the last frame, and what was slept since.
    last: Option<Instant>,
    slept: Duration,
    seen: u32,
    mean: f64,
    spread: f64,
    /// The length in use (none: the player's and the engine's own), and since when.
    held: Option<Duration>,
    since: Option<Instant>,
}

impl Smooth {
    const fn new() -> Smooth {
        Smooth { last: None, slept: Duration::ZERO, seen: 0, mean: 0.0, spread: 0.0, held: None, since: None }
    }

    /// A frame begins `now`; `world`: the game is past its menus.
    fn begins(&mut self, now: Instant, world: bool) {
        let last = self.last.replace(now);
        let slept = std::mem::take(&mut self.slept);
        let Some(last) = last.filter(|_| world) else { return };
        let work = now.saturating_duration_since(last).saturating_sub(slept);
        if work.is_zero() || work > LONGEST {
            return;
        }
        let w = work.as_secs_f64();
        if self.seen == 0 {
            self.mean = w;
        }
        self.seen = self.seen.saturating_add(1);
        self.spread += WEIGHT * ((w - self.mean).abs() - self.spread);
        self.mean += WEIGHT * (w - self.mean);
    }

    /// The length a frame is to have at least, once enough is known.
    fn length(&mut self, now: Instant) -> Option<Duration> {
        if self.seen < SEEN {
            return None;
        }
        let wanted = Duration::from_secs_f64((self.mean + self.spread).min(LONGEST.as_secs_f64()));
        let moves = match self.held {
            None => true,
            Some(held) => {
                (wanted.as_secs_f64() - held.as_secs_f64()).abs() > STEP * held.as_secs_f64()
                    && self.since.is_none_or(|since| now.saturating_duration_since(since) >= HOLDS)
            }
        };
        if moves {
            (self.held, self.since) = (Some(wanted), Some(now));
            tracing::info!("PC renderer: even pacing holds frames to {wanted:?} (mean {:.1} ms, spread {:.1} ms)", self.mean * 1e3, self.spread * 1e3);
        }
        self.held
    }
}

struct Clock {
    asked: Duration,
    /// The length of a frame now, since when, and the tick that was then.
    every: Duration,
    since: Instant,
    first: u64,
    /// The tick the last wait for each event ended on.
    last: [u64; 3],
}

impl Clock {
    /// Frames are `every` long from `now` on.
    fn set(&mut self, every: Duration, now: Instant) {
        // (Ticks only count up.)
        let first = self.last.into_iter().max().unwrap_or(0);
        (self.every, self.since, self.first) = (every, now, first);
    }

    /// The tick a wait for `event` that begins `now` and lasts `limit` at the most is to end on, and how long that takes. (Longer than `limit`: its
    /// time is up first.)
    fn next(&self, event: usize, limit: Duration, now: Instant) -> (u64, Duration) {
        let (gone, every) = (now.saturating_duration_since(self.since).as_nanos(), self.every.as_nanos().max(1));
        let last = self.last[event];
        let tick = (self.first + (gone / every) as u64 + 1).max(last + 1);
        let left = Duration::from_nanos((u128::from(tick - self.first) * every).saturating_sub(gone) as u64);
        // What has happened since the last wait for it ended is not waited for again: a frame that took longer than a tick goes on at once. (Not
        // for a wait that only looks.)
        if limit >= left && tick > last + 1 { (tick - 1, Duration::ZERO) } else { (tick, left) }
    }
}

/// See the module.
pub(super) struct Pace {
    clock: Mutex<Clock>,
    /// The most frames a second the player wants.
    cap: fn() -> Option<u32>,
    /// Is told that a frame begins, with the length it should have, and says its number.
    begins: fn(Duration) -> u64,
    /// Waits that ended with their event, of them at once, and with their time; microseconds slept.
    counts: [AtomicU64; 4],
    smooth: Mutex<Smooth>,
}

impl Pace {
    pub(super) fn new(cap: fn() -> Option<u32>, begins: fn(Duration) -> u64) -> Pace {
        let clock = Clock { asked: SIXTIETH, every: SIXTIETH, since: Instant::now(), first: 0, last: [0; 3] };
        Pace { clock: Mutex::new(clock), cap, begins, counts: Default::default(), smooth: Mutex::new(Smooth::new()) }
    }

    fn clock(&self) -> std::sync::MutexGuard<'_, Clock> {
        self.clock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The length of a frame: the engine's and the player's, and with even pacing not shorter than what the card usually needs.
    fn every(&self, asked: Duration, now: Instant) -> Duration {
        let every = length(asked, (self.cap)());
        if !even() {
            return every;
        }
        let mut smooth = self.smooth.lock().unwrap_or_else(PoisonError::into_inner);
        smooth.length(now).map_or(every, |usual| every.max(usual))
    }

    /// The engine wants frames of so many microseconds (0: as it likes).
    pub(super) fn set(&self, microseconds: u32) {
        let asked = if microseconds == 0 { SIXTIETH } else { Duration::from_micros(microseconds.into()) };
        let now = Instant::now();
        let every = self.every(asked, now);
        {
            let mut c = self.clock();
            c.asked = asked;
            c.set(every, now);
        }
        tracing::info!("PC renderer: the engine wants a frame every {microseconds} microseconds; it gets one every {every:?}");
    }

    /// Waits for an event, `milliseconds` at the most. Whether it came, and the number of the frame that begins with it.
    pub(super) fn wait(&self, event: u32, milliseconds: u32, how: u32) -> (bool, Option<u64>) {
        let place = (event as usize).min(2);
        let limit = Duration::from_millis(milliseconds.into());
        let (tick, left, every) = {
            let mut c = self.clock();
            let now = Instant::now();
            // (The player may have changed it.)
            let every = self.every(c.asked, now);
            if every != c.every {
                c.set(every, now);
            }
            let (tick, left) = c.next(place, limit, now);
            (tick, left, every)
        };
        let came = left <= limit;
        let slept = left.min(limit);
        sleep(slept);
        if came {
            let mut c = self.clock();
            c.last[place] = c.last[place].max(tick);
        }
        let [with, at_once, without, time] = &self.counts;
        if came { with } else { without }.fetch_add(1, Relaxed);
        at_once.fetch_add((came && left.is_zero()).into(), Relaxed);
        time.fetch_add(slept.as_micros() as u64, Relaxed);
        super::hold::slept(slept);
        let begins = event == FRAME && (came || how & BEGINS_ANYWAY != 0);
        if even() {
            let mut smooth = self.smooth.lock().unwrap_or_else(PoisonError::into_inner);
            smooth.slept += slept;
            if begins {
                smooth.begins(Instant::now(), super::frames::world_drawn());
            }
        }
        (came, begins.then(|| (self.begins)(every)))
    }

    pub(super) fn line(&self) -> String {
        let (asked, every) = {
            let c = self.clock();
            (c.asked, c.every)
        };
        let [with, at_once, without, time] = self.counts.each_ref().map(|c| c.load(Relaxed));
        format!("pace: a frame every {every:?} (the engine asks for {asked:?}); {with} waits for an event, {at_once} of them over at once, {without} that only looked; slept {} ms in all", time / 1000)
    }
}

fn sleep(time: Duration) {
    if time.is_zero() {
        return;
    }
    let until = Instant::now() + time;
    if let Some(most) = time.checked_sub(AWAKE) {
        std::thread::sleep(most);
    }
    while Instant::now() < until {
        std::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_frame_is_as_long_as_the_engine_and_the_player_want() {
        let of = |us, cap| length(Duration::from_micros(us), cap).as_micros();
        assert_eq!([None, Some(0), Some(60), Some(240), Some(40), Some(30)].map(|cap| of(16_667, cap)), [16_667, 16_667, 16_666, 4_166, 25_000, 33_333]);
        // Shorter than its shortest is no shorter than the player's.
        assert_eq!((of(8_333, None), of(8_333, Some(60))), (8_333, 16_666));
        // What it wants longer stays; a player who wants fewer gets fewer.
        assert_eq!([None, Some(240), Some(20)].map(|cap| of(33_333, cap)), [33_333, 33_333, 50_000]);
    }

    #[test]
    fn an_event_happens_once_a_tick_and_lateness_does_not_add_up() {
        let start = Instant::now();
        let mut c = Clock { asked: SIXTIETH, every: 10 * MS, since: start, first: 0, last: [0; 3] };
        let ever = 1000 * MS;
        assert_eq!(c.next(2, ever, start + 3 * MS), (1, 7 * MS));
        c.last[2] = 1;
        // Woken a little early: the next one is a tick later all the same. Another event has its own.
        assert_eq!(c.next(2, ever, start + 9 * MS), (2, 11 * MS));
        assert_eq!(c.next(0, ever, start + 9 * MS), (1, MS));
        // A little late: the wait is shorter by that.
        assert_eq!(c.next(2, ever, start + 12 * MS), (2, 8 * MS));
        // Late by more than a tick: over at once, on the tick that passed; and then in step again.
        assert_eq!(c.next(2, ever, start + 34 * MS), (3, Duration::ZERO));
        c.last[2] = 3;
        assert_eq!(c.next(2, ever, start + 34 * MS), (4, 6 * MS));
        // One that only looks finds nothing unless the tick is that near.
        assert_eq!(c.next(0, Duration::ZERO, start + 34 * MS), (4, 6 * MS));
        // Frames of another length count on from the last tick.
        c.set(20 * MS, start + 50 * MS);
        assert_eq!(c.next(2, ever, start + 55 * MS), (4, 15 * MS));
        assert_eq!(c.next(0, ever, start + 55 * MS), (3, Duration::ZERO));
    }

    #[test]
    fn even_pacing_holds_to_the_usual_length_and_not_to_a_stall() {
        let start = Instant::now();
        let mut s = Smooth::new();
        let mut at = start;
        assert_eq!(s.length(at), None);
        // Frames of 60 to 80 ms (mean 70), then a stall of a second that is not counted.
        for n in 0..200u32 {
            at += (60 + 20 * (n % 2)) * MS;
            s.begins(at, true);
        }
        at += 1000 * MS;
        s.begins(at, true);
        let held = s.length(at).expect("enough frames");
        assert!(held > 70 * MS && held < 85 * MS, "{held:?}");
        // Not moved again at once, or for a small change.
        assert_eq!(s.length(at + MS), Some(held));
        // What the pace slept is not work: 70 ms frames with 20 ms slept are 50 ms frames.
        let mut t = Smooth::new();
        let mut at = start;
        for _ in 0..100 {
            at += 70 * MS;
            t.slept += 20 * MS;
            t.begins(at, true);
        }
        assert!((t.mean - 0.050).abs() < 0.001, "{}", t.mean);
    }

    #[test]
    fn a_frame_is_counted_where_it_begins() {
        static BEGAN: AtomicU64 = AtomicU64::new(0);
        let p = Pace::new(|| Some(200), |every| {
            assert_eq!(every, 5 * MS);
            BEGAN.fetch_add(1, Relaxed) + 1
        });
        p.set(16_667);
        // The engine's loop: it looks whether its frame may begin and begins it, and waits for the turn of the picture.
        let began = Instant::now();
        for n in 1..=10 {
            assert_eq!(p.wait(FRAME, 0, BEGINS_ANYWAY).1, Some(n));
            assert_eq!(p.wait(2, u32::MAX, 0), (true, None));
        }
        let took = began.elapsed();
        assert!(took >= 49 * MS && took < 90 * MS, "{took:?}");
        // One that only looks, and does not begin it.
        assert_eq!(p.wait(FRAME, 0, 0), (false, None));
        assert_eq!(BEGAN.load(Relaxed), 10);
        // And one that waits for it.
        assert_eq!(p.wait(FRAME, u32::MAX, 0), (true, Some(11)));
    }
}

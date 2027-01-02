//! What the game costs the PC: how busy its processor and its graphics card are, and the memory of both.
use std::time::{Duration, Instant};

use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};

use super::figures::Figures;
use super::power::Power;
use crate::{render, settings};

/// Time on all processors together: with this program, with nothing, and all there was.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Spent {
    game: u64,
    idle: u64,
    all: u64,
}

impl Spent {
    fn now() -> Option<Spent> {
        let time = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 7];
        let [born, gone, kernel, user, idle, all_kernel, all_user] = &mut t;
        // SAFETY: plain questions about this process and the system, with room for the answers.
        let known = unsafe { GetProcessTimes(GetCurrentProcess(), born, gone, kernel, user) != 0 && GetSystemTimes(idle, all_kernel, all_user) != 0 };
        // (The kernel's time has the idle time in it.)
        known.then(|| Spent { game: time(t[2]) + time(t[3]), idle: time(t[4]), all: time(t[5]) + time(t[6]) })
    }

    /// How busy the processor was since `before`, in percent: with the game, with everything.
    fn since(self, before: Spent) -> Option<[f32; 2]> {
        let all = self.all.checked_sub(before.all).filter(|&all| all > 0)? as f32;
        let part = |n: u64| (100.0 * n as f32 / all).clamp(0.0, 100.0);
        Some([part(self.game.saturating_sub(before.game)), 100.0 - part(self.idle.saturating_sub(before.idle))])
    }
}

/// What was last asked for, and what came of it.
#[derive(Default)]
pub(super) struct Load {
    spent: Option<(Instant, Spent)>,
    processor: Option<[f32; 2]>,
    worked: Option<(Instant, Vec<u64>)>,
    card: Option<f32>,
    power: Option<Power>,
}

/// How busy the busiest of the card's engines was, in percent: what each has worked for the game before and by now, in tenths of a microsecond.
fn busy(before: &[u64], now: &[u64], over: Duration) -> Option<f32> {
    let most = now.iter().zip(before).map(|(now, before)| now.saturating_sub(*before)).max()?;
    Some((100.0 * most as f32 / (10.0 * over.as_micros().max(1) as f32)).min(100.0))
}

impl Load {
    /// Shorter than this the counts of time say little.
    const OVER: Duration = Duration::from_millis(900);

    /// Puts it all into the figures. (`all`: what only the whole panel shows too.)
    pub(super) fn fill(&mut self, figures: &mut Figures, now: Instant, all: bool) {
        if !all {
            self.power = None;
        } else {
            figures.watts = self.power.get_or_insert_with(Power::begin).now();
            // (A card of its own draws what the processor's chip knows nothing of.)
            figures.watts[1] = figures.watts[1].filter(|_| render::card_within());
        }
        match self.spent {
            Some((since, before)) if now.saturating_duration_since(since) >= Self::OVER => {
                if let Some(spent) = Spent::now() {
                    self.processor = spent.since(before);
                    self.spent = Some((now, spent));
                }
            }
            None => self.spent = Spent::now().map(|spent| (now, spent)),
            _ => {}
        }
        match &self.worked {
            Some((since, before)) => {
                let over = now.saturating_duration_since(*since);
                if over >= Self::OVER {
                    let worked = render::card_worked().unwrap_or_default();
                    self.card = busy(before, &worked, over);
                    self.worked = Some((now, worked));
                }
            }
            None => self.worked = render::card_worked().map(|worked| (now, worked)),
        }
        figures.processor = self.processor;
        figures.memory = memory();
        figures.card = render::card_busy().or(self.card);
        figures.card_memory = render::card_memory_used();
        figures.pipelines = render::pipelines();
        figures.most = settings::value("frame_rate").filter(|&most| most > 0.0).map(|most| most as f32);
        figures.sizes = settings::output().and_then(|(w, h)| {
            let drawn = render::xess::render_size([w as i32, h as i32])?;
            Some([drawn.map(|side| side as u32), [w, h]])
        });
    }
}

/// The game's memory (what is its alone, in the PC's memory or put away), the PC's, and what is left of that and of the file it is put away to.
fn memory() -> Option<[u64; 3]> {
    let mut game = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: questions about this process and the system; both structures say how large they are.
    unsafe {
        let own = windows::Win32::Foundation::HANDLE(GetCurrentProcess());
        if !K32GetProcessMemoryInfo(own, (&raw mut game).cast::<PROCESS_MEMORY_COUNTERS>(), game.cb).as_bool() {
            return None;
        }
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut all) != 0).then_some([game.PrivateUsage as u64, all.ullTotalPhys, all.ullAvailPageFile])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_processor_is_busy_with_what_is_not_idle() {
        let before = Spent { game: 100, idle: 1000, all: 5000 };
        let now = Spent { game: 1100, idle: 3500, all: 10_000 };
        assert_eq!(now.since(before), Some([20.0, 50.0]));
        assert_eq!(before.since(before), None);
        // (Idle time is counted by itself, and may be a little more than all.)
        assert_eq!(Spent { game: 100, idle: 7000, all: 10_000 }.since(before), Some([0.0, 0.0]));
    }

    #[test]
    fn a_card_is_as_busy_as_its_busiest_engine() {
        let second = Duration::from_secs(1);
        assert_eq!(busy(&[5_000_000, 0, 7], &[7_500_000, 9_000_000, 7], second), Some(90.0));
        assert_eq!(busy(&[0], &[30_000_000], second), Some(100.0));
        // Another card, or none that says anything.
        assert_eq!(busy(&[9], &[3], second), Some(0.0));
        assert_eq!(busy(&[], &[], second), None);
    }

    #[test]
    fn this_program_has_memory_and_takes_time() {
        let [game, all, left] = memory().unwrap();
        assert!(game > 1 << 20 && all > game && left > 1 << 20, "{game} {all} {left}");
        let (mut load, mut figures, t) = (Load::default(), Figures::default(), Instant::now());
        load.fill(&mut figures, t, false);
        assert_eq!(figures.processor, None);
        let before = Spent::now().unwrap();
        while Spent::now().unwrap() == before {
            std::hint::spin_loop();
        }
        load.fill(&mut figures, t + Duration::from_secs(1), false);
        let [game, all] = figures.processor.unwrap();
        assert!((0.0..=100.0).contains(&game) && (0.0..=100.0).contains(&all), "{game} {all}");
    }
}

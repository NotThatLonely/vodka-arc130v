//! How the game runs: how long its frames take, what they cost the PC, and what holds them back. VODKA's panel shows it ([`PerfView`]; how that looks
//! is `larp-overlay`'s).
use larp_overlay::perf::{Cpu, FrameGeneration, Full, Lows, Pipelines};
use larp_overlay::{Limiter, PerfView, Vram};

use super::power::Watts;

/// The numbers. Whatever is not known has no line.
#[derive(Clone, Default, Debug)]
pub(super) struct Figures {
    /// How long a frame took on average in the last second (milliseconds, as all of them here).
    pub(super) frame: Option<f32>,
    /// How many pictures are shown to one of the game's, if there are more.
    pub(super) each: Option<u32>,
    /// ... on average the slowest hundredth of the frames of the last minute, the slowest thousandth, and the longest.
    pub(super) slow: Option<[f32; 3]>,
    /// The last frames, one after the other.
    pub(super) last: Vec<f32>,
    /// The size the game draws and the size it is shown in, if those are two.
    pub(super) sizes: Option<[[u32; 2]; 2]>,
    /// The most frames there are to be in a second.
    pub(super) most: Option<f32>,
    /// How busy the graphics card is (percent), and its memory: what the game has of it, and what it may have.
    pub(super) card: Option<f32>,
    pub(super) card_memory: Option<[u64; 2]>,
    /// How busy the processor is: with the game, with everything.
    pub(super) processor: Option<[f32; 2]>,
    /// What the processor's cores, the graphics in its chip and all of that chip draw.
    pub(super) watts: Watts,
    /// Ordinary memory: what the game has, what there is in the PC, and what is left with the file it is put away to.
    pub(super) memory: Option<[u64; 3]>,
    /// The card's time of a frame for making it larger, and for the pictures between it and the one before.
    pub(super) upscaling: Option<f32>,
    pub(super) between: Option<f32>,
    /// Pipelines: those there are, and those that are being made.
    pub(super) pipelines: [u64; 2],
}

/// The graph is of so much time (milliseconds).
const GRAPH: f32 = 12_000.0;

const GB: u64 = 1 << 30;

fn gb(bytes: u64) -> f64 {
    bytes as f64 / GB as f64
}

impl Figures {
    /// What the times of the last minute's frames say, the oldest first.
    pub(super) fn of_frames(times: &[f32]) -> Figures {
        let last = |over: f32| {
            let mut gone = 0.0;
            let within = times.iter().rev().take_while(|&&t| {
                let within = gone < over;
                gone += t;
                within
            });
            &times[times.len() - within.count()..]
        };
        let recent = last(1000.0);
        let mean = |of: &[f32]| of.iter().sum::<f32>() / of.len() as f32;
        let mut sorted = times.to_vec();
        sorted.sort_by(|a, b| b.total_cmp(a));
        let slowest = |part: usize| mean(&sorted[..sorted.len().div_ceil(part)]);
        Figures {
            frame: (!recent.is_empty()).then(|| mean(recent)),
            slow: (!sorted.is_empty()).then(|| [slowest(100), slowest(1000), sorted[0]]),
            last: last(GRAPH).to_vec(),
            ..Figures::default()
        }
    }

    /// Frames of the game's in a second.
    pub(super) fn rate(&self) -> Option<f32> {
        self.frame.filter(|&ms| ms > 0.0).map(|ms| 1000.0 / ms)
    }

    pub(super) fn memory_of_card(&self) -> Option<Vram> {
        self.card_memory.map(|[used, budget]| Vram { used, budget, ..Vram::default() })
    }

    /// The panel: all of it, or only how fast the game runs. (`version`: VODKA's.)
    pub(super) fn view(&self, all: bool, version: &str) -> PerfView {
        let fps = self.rate();
        PerfView {
            minimal: false,
            version: version.into(),
            fps,
            frame_ms: self.frame,
            frames_ms: self.last.clone(),
            frame_generation: self.each.zip(fps).map(|(each, fps)| {
                let ratio = each as f32;
                FrameGeneration { backend: if crate::render::streamline::shown_each() > 1 { "DLSS" } else { "XeSS" }.into(), ratio, fps: fps * ratio }
            }),
            render: self.sizes.map(|[drawn, shown]| (drawn, shown)),
            lows: self.slow.map(|[one_percent_ms, tenth_percent_ms, longest_ms]| Lows { one_percent_ms, tenth_percent_ms, longest_ms }),
            limiter: self.limiter().filter(|limiter| all || limiter.urgent),
            full: all.then(|| {
                let [ram, ram_total, _] = self.memory.unwrap_or_default();
                Box::new(Full {
                    gpu_percent: self.card,
                    cpu_watts: self.watts[0],
                    gpu_watts: self.watts[1],
                    chip_watts: self.watts[2],
                    upscale_ms: self.upscaling,
                    generation_ms: self.between,
                    cpu: self.processor.map(|[own, pc]| Cpu { own, pc, busiest_thread: None }),
                    ram,
                    ram_total,
                    vram: self.memory_of_card(),
                    pipelines: Pipelines { ready: self.pipelines[0], making: self.pipelines[1], queued: 0 },
                    ..Full::default()
                })
            }),
        }
    }

    /// What holds the frames back, as VODKA has always said it (`crates/larp-gpu/src/overlay/advisor.rs`): the card's memory, the PC's, pipelines
    /// that are made, the limit the player set, and last which of the card and the processor is waited for.
    pub(super) fn limiter(&self) -> Option<Limiter> {
        let say = |headline: String, figure: Option<String>, tip: &str, urgent| Some(Limiter { headline, figure, tip: Some(tip.into()), urgent });
        let fps = self.rate();
        let suffers = fps.is_some_and(|fps| fps < self.most.map_or(45.0, |most| 0.9 * most));
        let upscaled = self.sizes.is_some();
        if let Some([used, budget]) = self.card_memory.filter(|&[_, budget]| budget > 0)
            && (used > budget || suffers && used as f64 >= 0.98 * budget as f64)
        {
            let tip = if upscaled { "Lower the texture quality or upscaling mode" } else { "Turn on upscaling or lower the texture quality" };
            return say("VRAM is full".into(), Some(format!("{:.1} of {:.1} GB", gb(used), gb(budget))), tip, true);
        }
        if let Some([_, _, left]) = self.memory.filter(|&[_, _, left]| left < 2 * GB) {
            return say("System memory is low".into(), Some(format!("{:.1} GB left", gb(left))), "Close background apps", true);
        }
        let waiting = self.pipelines[1];
        if waiting >= 10 || waiting >= 4 && suffers {
            let left = format!("{} left", larp_overlay::count(waiting));
            return say("Preparing shaders".into(), Some(left), "Stutters should ease when this finishes", false);
        }
        if let (Some(most), Some(fps)) = (self.most, fps)
            && fps >= 0.95 * most
        {
            let tip = if most < 240.0 { "Raise the frame rate limit in Settings" } else { "Settings has no higher frame rate limit" };
            return say(format!("Capped at {most:.0} FPS"), None, tip, false);
        }
        let busy = self.card?;
        if busy >= 85.0 {
            let tip = match (upscaled, self.each) {
                (false, _) => "Turn on upscaling",
                (true, None) => "Turn on frame generation or lower the upscaling mode",
                (true, Some(_)) => "Lower the upscaling mode",
            };
            return say("GPU is the limit".into(), Some(format!("{busy:.0}% busy")), tip, false);
        }
        let tip = match (upscaled, self.each) {
            (_, Some(_)) => "Close background apps. Lower graphics won't help",
            (false, None) => "Turn on upscaling, then frame generation",
            (true, None) => "Turn on frame generation. Lower graphics won't help",
        };
        say("CPU is the limit".into(), Some(format!("GPU {busy:.0}% busy")), tip, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_second_and_the_slowest_frames_of_a_minute() {
        // A minute of sixty a second, of which three frames are late, then a second of a hundred.
        let mut times = vec![1000.0 / 60.0; 3600];
        (times[7], times[900], times[1800]) = (300.0, 60.0, 90.0);
        times.extend([10.0; 100]);
        let f = Figures::of_frames(&times);
        assert_eq!(f.frame, Some(10.0));
        let [hundredth, thousandth, longest] = f.slow.unwrap();
        // Thirty-seven of 3700, and four.
        let usual = 1000.0 / 60.0;
        assert!((hundredth - (450.0 + 34.0 * usual) / 37.0).abs() < 1e-2, "{hundredth}");
        assert!((thousandth - (450.0 + usual) / 4.0).abs() < 1e-2, "{thousandth}");
        assert_eq!(longest, 300.0);
        // The graph: that second, and eleven of the minute before.
        assert!((759..=762).contains(&f.last.len()) && f.last[..] == times[times.len() - f.last.len()..], "{}", f.last.len());
        // One frame longer than a second is the last second's; and before the first there is nothing.
        assert_eq!(Figures::of_frames(&[5.0, 2000.0]).frame, Some(2000.0));
        let none = Figures::of_frames(&[]);
        assert!(none.frame.is_none() && none.slow.is_none() && none.last.is_empty());
    }

    #[test]
    fn only_what_is_known_is_shown() {
        let mut f = Figures::of_frames(&[20.0; 100]);
        let simple = f.view(false, "1.2.3");
        assert_eq!((simple.fps, simple.version.as_str(), simple.full), (Some(50.0), "1.2.3", None));
        assert!(simple.frame_generation.is_none() && simple.render.is_none() && simple.limiter.is_none());
        (f.each, f.card, f.card_memory) = (Some(4), Some(97.4), Some([9 * GB, 10 * GB]));
        f.watts = [Some(8.3), None, Some(28.0)];
        (f.processor, f.memory, f.pipelines) = (Some([41.6, 55.0]), Some([13 * GB, 32 * GB, 9 * GB]), [1200, 3]);
        let view = f.view(true, "");
        let full = view.full.clone().unwrap();
        assert_eq!(view.frame_generation.as_ref().map(|g| (g.ratio, g.fps)), Some((4.0, 200.0)));
        assert_eq!((full.gpu_percent, full.ram, full.ram_total, full.pipelines.making), (Some(97.4), 13 * GB, 32 * GB, 3));
        assert_eq!((full.cpu_watts, full.gpu_watts, full.chip_watts), (Some(8.3), None, Some(28.0)));
        assert_eq!((full.vram.map(|v| (v.used, v.budget)), full.cpu.map(|c| c.own)), (Some((9 * GB, 10 * GB)), Some(41.6)));
        // It can be drawn, also without a single number.
        for view in [view, Figures::default().view(true, ""), Figures::default().view(false, "")] {
            let picture = view.draw(&larp_overlay::Theme::EMBER, 1.0);
            assert_eq!(picture.pixels.len(), (picture.width * picture.height) as usize);
        }
    }

    #[test]
    fn what_holds_the_frames_back() {
        let says = |f: &Figures| f.limiter().map(|l| (l.headline, l.urgent));
        let is = |what: &str, urgent| Some((what.to_owned(), urgent));
        let mut f = Figures::of_frames(&[20.0; 100]);
        assert_eq!(says(&f), None, "nobody knows how busy the card is");
        f.sizes = Some([[960, 600], [1920, 1200]]);
        f.card = Some(97.0);
        assert_eq!(says(&f), is("GPU is the limit", false));
        f.card = Some(40.0);
        assert_eq!(says(&f), is("CPU is the limit", false));
        f.most = Some(50.0);
        assert_eq!(says(&f), is("Capped at 50 FPS", false));
        f.pipelines = [0, 5];
        assert_eq!(says(&f), is("Capped at 50 FPS", false));
        f.most = Some(60.0);
        assert_eq!(says(&f), is("Preparing shaders", false), "a few only count while frames are late");
        f.memory = Some([20 * GB, 32 * GB, GB]);
        assert_eq!(says(&f), is("System memory is low", true));
        f.card_memory = Some([99 * GB, 100 * GB]);
        assert_eq!(says(&f), is("VRAM is full", true));
        f.most = Some(50.0);
        assert_eq!(says(&f), is("System memory is low", true), "nearly full is nothing bad by itself");
        f.card_memory = Some([101 * GB, 100 * GB]);
        assert_eq!(says(&f), is("VRAM is full", true));
        assert!(f.view(false, "").limiter.is_some() && f.view(false, "").full.is_none());
    }
}

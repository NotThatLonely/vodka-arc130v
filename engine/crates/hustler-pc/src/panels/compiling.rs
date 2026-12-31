//! A word to the player while the driver compiles pipelines the game draws with for the first time (docs/PC_RENDER.md, "Pipelines before play"): how
//! many of them are done, as VODKA always said it. It also says that Intel's frame generation begins, which compiles programs of its own before
//! anything is shown; and as long as the starting game shows nothing at all, VODKA's mark stands in the middle.
//!
//! The game's picture may stand still meanwhile, and what the renderer lays over it with it. So these are windows of their own in front of the game's,
//! with a thread of their own. They are there only as long as they have something to say; keys and mouse go past them.
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use larp_overlay::{Notice, widgets};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

use super::paint::lay;
use super::{Fit, Pane, opacity, pane, theme};
use crate::system::window;

/// How often it looks how far they are.
const OFTEN: Duration = Duration::from_millis(100);
/// What takes no longer than this is not worth a word.
const LONG: Duration = Duration::from_millis(400);
/// So long it says that all are done.
const STAYS: Duration = Duration::from_millis(600);

/// The pipelines asked for since none was waited for.
#[derive(Default)]
struct Batch {
    /// How many were over before it.
    before: u64,
    /// Since when the driver compiles some of it.
    since: Option<Instant>,
    /// What was said last, and when.
    said: Option<(Instant, u64)>,
}

impl Batch {
    /// What there is to say, if anything: how many are done of how many. The numbers are those of [`crate::render`]'s `Pipelines::progress`.
    fn look(&mut self, [over, waiting, compiles]: [u64; 3], now: Instant) -> Option<(u64, u64)> {
        if waiting == 0 {
            (self.before, self.since) = (over, None);
            return self.said.filter(|(at, _)| now.duration_since(*at) < STAYS).map(|(_, all)| (all, all));
        }
        if compiles > 0 {
            self.since.get_or_insert(now);
        }
        self.since.filter(|since| now.duration_since(*since) >= LONG)?;
        let done = over.saturating_sub(self.before);
        self.said = Some((now, done + waiting));
        Some((done, done + waiting))
    }
}

/// Whether something is so, and has been for [`LONG`].
fn lasts(since: &mut Option<Instant>, is: bool, now: Instant) -> bool {
    *since = is.then(|| since.unwrap_or(now));
    since.is_some_and(|since| now.duration_since(since) >= LONG)
}

/// Looks for as long as the game runs. `generator`: Intel's frame generation begins; `blank`: the starting game shows nothing; `all_is_well`: says to the
/// game's watchdog that a frame without an end is none to end the game for.
pub(crate) fn run(progress: impl Fn() -> [u64; 3], generator: impl Fn() -> bool, blank: impl Fn() -> bool, all_is_well: impl Fn()) {
    let hidden = std::env::var("LARP_HIDE_PIPELINE_BANNER").is_ok_and(|v| v.trim() == "1");
    let (mut batch, mut begins, mut empty) = (Batch::default(), None, None);
    let mut cards: [Option<Card>; 2] = [None, None];
    loop {
        std::thread::sleep(OFTEN);
        let now = Instant::now();
        let compiles = batch.look(progress(), now);
        if compiles.is_some() {
            all_is_well();
        }
        let word = if lasts(&mut begins, generator(), now) { Some(Says::Generator) } else { compiles.map(Says::Compiled) };
        let mark = lasts(&mut empty, blank(), now).then_some(Says::Mark);
        let inside = window::inside().filter(|_| window::in_front());
        for (card, says) in cards.iter_mut().zip([word.filter(|_| !hidden), mark]) {
            *card = says.zip(inside).and_then(|(says, inside)| {
                let mut card = card.take().or_else(Card::new)?;
                card.show(says, inside);
                Some(card)
            });
        }
    }
}

/// What a window says.
#[derive(Clone, Copy, PartialEq)]
enum Says {
    /// So many of so many are compiled.
    Compiled((u64, u64)),
    Generator,
    Mark,
}

impl Says {
    fn picture(self, inside: [u32; 2]) -> Arc<Pane> {
        let (headline, detail, done) = match self {
            Says::Compiled(done) => ("Compiling shaders", "The game may pause for a few seconds.", Some(done)),
            Says::Generator => ("Preparing XeSS frame generation", "The first time takes longest.", None),
            Says::Mark => {
                let fit = Fit::middle(inside, widgets::mark_size());
                return pane(widgets::mark(theme(), fit.scale), fit.at);
            }
        };
        let (notice, most) = (Notice::Progress { headline: headline.into(), detail: Some(detail.into()), done, warning: None }, f32::MAX);
        let fit = Fit::top(inside, notice.size(most));
        pane(notice.draw_with_opacity(&theme().for_opacity(opacity()), fit.scale, most, opacity()), fit.at)
    }
}

/// The window. It belongs to the thread that made it.
struct Card {
    window: HWND,
    /// What is on it, and over what part of the screen it was laid.
    is: Option<(Says, [i32; 4])>,
}

impl Card {
    fn new() -> Option<Card> {
        // (Not the game's child: Windows would have the two threads wait for each other.)
        let more = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        // SAFETY: a plain creation, of a class of Windows' own.
        let window = unsafe { CreateWindowExW(more, w!("Static"), w!(""), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), null()) };
        (!window.is_null()).then_some(Card { window, is: None })
    }

    fn show(&mut self, says: Says, inside: [i32; 4]) {
        // SAFETY: messages for this thread's windows, with room for one.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&message);
            }
        }
        if self.is.replace((says, inside)) == Some((says, inside)) {
            return;
        }
        let [left, top, width, height] = inside;
        let pane = says.picture([width as u32, height as u32]);
        if let Err(why) = lay(self.window, Some([left + pane.at[0] as i32, top + pane.at[1] as i32]), pane.size, &pane.texels) {
            tracing::warn!("panels: how far the shaders are is not shown: {why}");
        }
        // SAFETY: this thread's window.
        unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        // SAFETY: this thread's window.
        unsafe { DestroyWindow(self.window) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_speaks_only_of_what_the_driver_takes_long_for() {
        let (mut batch, began) = (Batch::default(), Instant::now());
        let mut at = |ms, numbers| batch.look(numbers, began + Duration::from_millis(ms));
        // Thousands from disk at the start, and one that is compiled in no time.
        assert_eq!([at(0, [0, 4000, 0]), at(2000, [3000, 1000, 0]), at(2100, [4000, 0, 0])], [None; 3]);
        assert_eq!([at(3000, [4000, 1, 1]), at(3300, [4000, 1, 1]), at(3400, [4001, 0, 0])], [None; 3]);
        // Seven at once: it counts from there on, more may come, and in the end it says so for a moment.
        assert_eq!([at(5000, [4001, 7, 6]), at(5300, [4001, 7, 6])], [None; 2]);
        assert_eq!(at(5400, [4001, 7, 6]), Some((0, 7)));
        assert_eq!(at(9000, [4006, 3, 3]), Some((5, 8)));
        assert_eq!([at(9100, [4009, 0, 0]), at(9500, [4009, 0, 0]), at(9700, [4009, 0, 0])], [Some((8, 8)), Some((8, 8)), None]);
        assert_eq!(at(9800, [4009, 1, 1]), None, "the next one begins anew");
    }

    #[test]
    fn what_ends_soon_is_not_worth_a_word() {
        let (mut since, began) = (None, Instant::now());
        let mut at = |ms, is| lasts(&mut since, is, began + Duration::from_millis(ms));
        assert_eq!([at(0, true), at(300, true), at(350, false), at(360, true), at(700, true), at(760, true)], [false, false, false, false, false, true]);
        assert!(!at(800, false));
    }

    /// The window itself, as Windows has it: there without being in front, and gone with its card. (With `HUSTLER_TEST_PICTURE` what is on it is written
    /// into that file, to be looked at.)
    #[test]
    fn the_window_lies_over_a_place_and_goes() {
        // SAFETY: plain questions.
        let (front, mut r) = unsafe { (GetForegroundWindow(), std::mem::zeroed()) };
        let mut card = Card::new().expect("a window");
        let window = card.window;
        card.show(Says::Compiled((3, 7)), [0, 0, 1920, 1200]);
        // SAFETY: as above.
        let shown = unsafe { IsWindowVisible(window) != 0 && GetWindowRect(window, &mut r) != 0 };
        assert!(shown && r.left > 700 && (r.left + r.right - 1920).abs() < 2 && (15..40).contains(&r.top), "{} {} {}", r.left, r.right, r.top);
        // SAFETY: as above.
        assert!(unsafe { GetForegroundWindow() } == front || front.is_null(), "it took the front");
        card.show(Says::Mark, [0, 0, 1920, 1200]);
        // SAFETY: as above.
        let known = unsafe { GetWindowRect(window, &mut r) } != 0;
        assert!(known && (r.left + r.right - 1920).abs() < 2 && (r.top + r.bottom - 1200).abs() < 2, "in the middle: {} {} {} {}", r.left, r.right, r.top, r.bottom);
        if let Ok(path) = std::env::var("HUSTLER_TEST_PICTURE") {
            // A dark screen with both on it.
            let mut screen = vec![0u32; 1920 * 1200];
            for pane in [Says::Generator, Says::Mark].map(|says| says.picture([1920, 1200])) {
                for (i, texel) in pane.texels.iter().enumerate().filter(|(_, t)| **t >> 24 != 0) {
                    let [x, y] = [i as u32 % pane.size[0] + pane.at[0], i as u32 / pane.size[0] + pane.at[1]];
                    screen[(y * 1920 + x) as usize] = *texel;
                }
            }
            let rgb: Vec<u8> = screen.iter().flat_map(|t| [(t >> 16) as u8, (t >> 8) as u8, *t as u8]).collect();
            std::fs::write(path, [b"P6 1920 1200 255\n".as_slice(), &rgb].concat()).unwrap();
        }
        drop(card);
        // SAFETY: as above.
        assert!(unsafe { IsWindow(window) } == 0);
    }
}

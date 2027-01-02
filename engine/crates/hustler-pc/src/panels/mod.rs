//! Panels of ours over the picture (`docs/PC_RENDER.md`, "Panels"): how the game runs (F9) and the player's settings (F10). They look as VODKA's
//! always have: the crate that draws them, `larp-overlay`, is that of the engine before this one.
//!
//! A thread of its own has them. It hears keys and mouse from the window, reads the pads while the menu is open, does what the player wants, and
//! paints a panel anew when something on it has changed. The renderer asks with every picture what lies over it: a look at one number as long as
//! nothing does.
mod art;
mod catalog;
pub(crate) mod compiling;
mod controls;
mod figures;
mod load;
mod menu;
mod page;
mod paint;
mod power;
pub(crate) mod waiting;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use hustler_input::{mnk, pad};
use larp_game::settings::When;
use larp_overlay::settings::{PadLook, Tag};
use larp_overlay::{Picture, Point, Size, Theme};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetKeyState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, ReleaseCapture, SetCapture, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::render::took::{self, Work};
use crate::{render, settings};
use figures::Figures;
use load::Load;
use menu::{Act, Do, Is, Item, Leaf, Line, Menu, Mouse, NEXT_START, Runs};

/// A panel as it lies over a picture.
pub(crate) struct Pane {
    /// Its upper left corner in the picture.
    pub(crate) at: [u32; 2],
    pub(crate) size: [u32; 2],
    /// Row by row: blue in the lowest byte, green, red, and how much it covers. The colours are multiplied by that.
    pub(crate) texels: Vec<u32>,
}

/// The menu is open.
static OPEN: AtomicBool = AtomicBool::new(false);
/// ... from the game's pause menu, which has a row of its own to quit: the page for that is left out.
static FROM_PAUSE: AtomicBool = AtomicBool::new(false);
/// ... and the next key or button of the mouse is for a control.
static LISTENS: AtomicBool = AtomicBool::new(false);
/// How much there is of the figures: none, one number, how fast the game runs, all.
static FIGURES: AtomicU8 = AtomicU8::new(0);
/// Whether all of them are shown, with the card's times.
pub(crate) fn shows_all() -> bool {
    FIGURES.load(Relaxed) == 3
}

/// How far down they reach in the middle of the picture's top, in thousandths of its height: a card that comes there goes below them.
static BELOW: AtomicU32 = AtomicU32::new(0);
/// The size of the pictures the panels lie over: width, height.
static PICTURE: AtomicU64 = AtomicU64::new(0);
/// Something lies over them.
static ANY: AtomicBool = AtomicBool::new(false);
static PANES: Mutex<Vec<Arc<Pane>>> = Mutex::new(Vec::new());
static THREAD: OnceLock<Sender<Event>> = OnceLock::new();

/// What the thread hears of.
enum Event {
    /// The menu was opened or closed, there are more or fewer figures, or the picture has another size.
    Changed,
    /// The player wants more or fewer figures.
    Figures,
    /// A key went down while the menu is open; again and again as long as it is held.
    Key { vk: u8, again: bool },
    /// The mouse, at a place in the picture (parts of its width and height).
    Mouse(Mouse, [f32; 2]),
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tell(event: Event) {
    if let Some(thread) = THREAD.get() {
        let _ = thread.send(event);
    }
}

/// Begins the thread that has the panels. Without it there are none, and the game runs as well.
pub fn install(game: &Path) {
    let (say, heard) = channel();
    let game = game.to_owned();
    let run = move || {
        art::show(&game);
        Panels::default().run(&heard);
    };
    match std::thread::Builder::new().name("pc-panels".into()).spawn(run) {
        Ok(_) => _ = THREAD.set(say),
        Err(e) => tracing::warn!("panels: there are none: {e}"),
    }
    if let Err(e) = std::thread::Builder::new().name("pc-panel-keys".into()).spawn(hear_keys) {
        tracing::warn!("panels: F9 and F10 are not heard: {e}");
    }
    if FIGURES.load(Relaxed) > 0 {
        tell(Event::Changed);
    }
}

/// So much of the figures is wanted ([`FIGURES`]).
pub(crate) fn figures(much: u8) {
    if FIGURES.swap(much, Relaxed) != much {
        tell(Event::Changed);
    }
}

/// Opens the menu, or closes it: the key for that, or the two buttons of a pad.
pub fn toggle() {
    if THREAD.get().is_some() {
        if !open() {
            FROM_PAUSE.store(false, Relaxed);
        }
        OPEN.fetch_xor(true, Relaxed);
        tell(Event::Changed);
    }
}

/// Opens the menu for the row "Vodka-Arc130V Settings" of the game's pause menu.
pub(crate) fn open_settings() {
    if THREAD.get().is_some() && !open() {
        FROM_PAUSE.store(true, Relaxed);
        OPEN.store(true, Relaxed);
        tell(Event::Changed);
    }
}

/// The menu is open: pads, keys and the mouse are its own.
pub fn open() -> bool {
    OPEN.load(Relaxed)
}

const F9: u8 = 0x78;
const F10: u8 = 0x79;

/// Hears F9 and F10 as Windows has them for all programs together. No message for the window comes of a press while the Game Bar takes all keys, and
/// that is when the button for one on a handheld's panel sends it: 0.2 s after it told the panel to close.
fn hear_keys() {
    let mut before = [true; 2];
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let here = crate::system::window::in_front();
        for (key, before) in [F9, F10].into_iter().zip(&mut before) {
            // SAFETY: a plain question.
            if went_down(before, unsafe { GetAsyncKeyState(key.into()) }) && here {
                pressed(key);
            }
        }
    }
}

/// Whether a key went down since Windows was asked last, by its answer (negative: it is down, odd: it was since then) and whether it was down `before`.
fn went_down(before: &mut bool, answer: i16) -> bool {
    !std::mem::replace(before, answer < 0) && answer != 0
}

/// F9 or F10 was pressed. False: it is another key.
pub(crate) fn pressed(key: u8) -> bool {
    match key {
        F9 => {
            FIGURES.store((FIGURES.load(Relaxed) + 1) % 4, Relaxed);
            tell(Event::Figures);
        }
        F10 => toggle(),
        _ => return false,
    }
    true
}

/// What lies over a picture of this size.
pub(crate) fn over(size: [u32; 2]) -> Vec<Arc<Pane>> {
    let picture = u64::from(size[0]) << 32 | u64::from(size[1]);
    if PICTURE.load(Relaxed) != picture {
        PICTURE.store(picture, Relaxed);
        tell(Event::Changed);
    }
    if ANY.load(Acquire) { lock(&PANES).clone() } else { Vec::new() }
}

/// A message for the game's window. True: it was for a panel, and Windows has nothing more to do with it.
pub(crate) fn message(window: HWND, message: u32, wparam: usize, lparam: isize) -> bool {
    const TAB: usize = 0x09;
    const STILL_DOWN: isize = 1 << 30;
    if THREAD.get().is_none() {
        return false;
    }
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    let again = lparam & STILL_DOWN != 0;
    match (wparam, message) {
        (_, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_MOUSEWHEEL) => {
            // (Others hear of it too: a button that was held as the menu opened is let go for the game.)
            mouse(window, message, wparam, lparam);
            false
        }
        (_, WM_SETCURSOR) if open() && lparam as u32 & 0xffff == HTCLIENT => {
            // SAFETY: plain calls on the window's thread; a cursor of the system's.
            unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW)) };
            true
        }
        // ([`hear_keys`] has them.)
        (0x78 | 0x79, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP) => true,
        (_, WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR) => open(),
        _ if down && open() => {
            // SAFETY: a plain question on the window's thread.
            let back = wparam == TAB && !LISTENS.load(Relaxed) && unsafe { GetKeyState(VK_SHIFT.into()) } < 0;
            tell(Event::Key { vk: if back { PAGE_UP } else { which(wparam, lparam) }, again });
            true
        }
        _ => false,
    }
}

const PAGE_UP: u8 = 0x21;

/// What the mouse does goes to the menu while that is open.
fn mouse(window: HWND, message: u32, wparam: usize, lparam: isize) {
    /// Where it was last.
    static LAST: AtomicIsize = AtomicIsize::new(-1);
    if message == WM_LBUTTONUP {
        // SAFETY: plain calls on the window's thread.
        unsafe {
            if GetCapture() == window {
                ReleaseCapture();
            }
        }
    }
    // (Windows says "it moves" of a mouse that lies still as well, and that must not take the choice from who has a pad in their hands. A button that
    // is to stand for a control goes the way of the input.)
    let lies_still = message == WM_MOUSEMOVE && LAST.swap(lparam, Relaxed) == lparam;
    if lies_still || !open() || LISTENS.load(Relaxed) {
        return;
    }
    let what = match message {
        WM_MOUSEMOVE => Mouse::Moves,
        WM_LBUTTONUP => Mouse::Up,
        WM_MOUSEWHEEL => Mouse::Wheel(-f32::from((wparam >> 16) as u16 as i16) / WHEEL_DELTA as f32),
        _ => {
            // SAFETY: a plain call on the window's thread. What is pulled along the panel stays in hand beside the window.
            unsafe { SetCapture(window) };
            Mouse::Down
        }
    };
    let mut inside = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a plain question with room for the answer.
    if unsafe { GetClientRect(window, &mut inside) } != 0 && inside.right > 0 && inside.bottom > 0 {
        let at = [lparam as u16 as i16, (lparam >> 16) as u16 as i16].map(f32::from);
        tell(Event::Mouse(what, [at[0] / inside.right as f32, at[1] / inside.bottom as f32]));
    }
}

/// The key that went down: of those there are two of, which one.
fn which(wparam: usize, lparam: isize) -> u8 {
    const EXTENDED: isize = 1 << 24;
    const SHIFT: usize = 0x10;
    const CONTROL: usize = 0x11;
    const ALT: usize = 0x12;
    let right = lparam & EXTENDED != 0;
    match wparam {
        // SAFETY: a plain question.
        SHIFT => match unsafe { MapVirtualKeyW((lparam >> 16 & 0xff) as u32, MAPVK_VSC_TO_VK_EX) } {
            0xa1 => 0xa1,
            _ => 0xa0,
        },
        CONTROL => 0xa2 + u8::from(right),
        ALT => 0xa4 + u8::from(right),
        other => other as u8,
    }
}

/// What a key wants of the menu. (Held down, only the ones that go somewhere do it again.)
fn wanted(vk: u8, again: bool) -> Option<Do> {
    let what = match vk {
        0x26 => Do::Up,
        0x28 => Do::Down,
        0x25 => Do::Left,
        0x27 => Do::Right,
        0x0d => Do::Enter,
        0x1b => Do::Back,
        PAGE_UP => Do::LeafBefore,
        0x22 | 0x09 => Do::LeafAfter,
        0x2e => Do::Reset,
        _ => return None,
    };
    (!again || matches!(what, Do::Up | Do::Down | Do::Left | Do::Right)).then_some(what)
}

/// The pads as the menu uses them: what goes down counts, and a direction that is held counts again and again.
#[derive(Default)]
struct Pads {
    held: Option<u32>,
    again: Option<(u32, Instant)>,
}

impl Pads {
    const DIRECTIONS: u32 = pad::UP | pad::DOWN | pad::LEFT | pad::RIGHT;
    const FIRST: Duration = Duration::from_millis(350);
    const EVERY: Duration = Duration::from_millis(90);

    /// The buttons that are pressed; the left stick is the four of the cross as well.
    fn buttons(now: &pad::PadState) -> u32 {
        let far = |v: f32, less: u32, more: u32| match v {
            ..=-0.6 => less,
            0.6.. => more,
            _ => 0,
        };
        now.buttons | far(now.left_y, pad::DOWN, pad::UP) | far(now.left_x, pad::LEFT, pad::RIGHT)
    }

    fn read(&mut self, buttons: u32, now: Instant) -> Option<Do> {
        // (What is held while the menu opens was meant for the game.)
        let before = self.held.replace(buttons).unwrap_or(buttons);
        let new = buttons & !before;
        let mut what = new;
        if new & Self::DIRECTIONS != 0 {
            self.again = Some((new & Self::DIRECTIONS, now + Self::FIRST));
        } else if let Some((which, at)) = self.again {
            if buttons & which == 0 {
                self.again = None;
            } else if now >= at {
                self.again = Some((which, now + Self::EVERY));
                what |= which;
            }
        }
        let all = [
            (pad::UP, Do::Up),
            (pad::DOWN, Do::Down),
            (pad::LEFT, Do::Left),
            (pad::RIGHT, Do::Right),
            (pad::A, Do::Enter),
            (pad::B, Do::Back),
            (pad::X, Do::Reset),
            (pad::LEFT_SHOULDER, Do::LeafBefore),
            (pad::RIGHT_SHOULDER, Do::LeafAfter),
        ];
        all.iter().find(|(button, _)| what & button != 0).map(|&(_, what)| what)
    }
}

const QUIT: &str = "Quit";

/// What the menu does with the game itself.
fn game() -> Leaf {
    let about = "Closes the game. What you did since the last save is lost.".into();
    let (label, is, value, usual) = ("Quit Game", Is::Does("Quit"), String::new(), String::new());
    let quit = Item { key: QUIT, label, about, is, value, usual, changed: false, applies: "Now", tag: None, note: None };
    Leaf { name: "Game", lines: vec![Line::Head { title: "Game", note: None, major: false }, Line::Item(quit)] }
}

/// All settings as the menu shows them, and what else there is on it.
fn leaves() -> Vec<Leaf> {
    let all = settings::shown();
    let find = |key: &str| all.iter().find(|o| o.def.key == key);
    let value = |key: &str| find(key).and_then(now).unwrap_or_default();
    let leaf = |tab: &catalog::Tab| {
        let mut lines = Vec::new();
        for group in tab.groups {
            let options = group.options.iter().filter(|e| (e.there)(&value)).filter_map(|e| Some(item(find(e.key)?, e)));
            let items: Vec<_> = options.chain(group.controls.iter().filter(|_| mnk::enabled()).filter_map(|key| controls::item(key))).collect();
            if !items.is_empty() || group.major {
                lines.push(Line::Head { title: group.title, note: group.note, major: group.major });
                lines.extend(items.into_iter().map(Line::Item));
            }
        }
        if lines.is_empty() {
            lines.push(Line::Head { title: "Keyboard and mouse controls are off.", note: None, major: false });
        }
        Leaf { name: tab.name, lines }
    };
    catalog::TABS.iter().map(leaf).chain((!FROM_PAUSE.load(Relaxed)).then(game)).collect()
}

/// The value an option has by now, if that is known.
fn now(o: &settings::Shown) -> Option<f64> {
    o.fixed.map(|(value, _)| value).or_else(|| Some(o.def.choices[o.pick?].value)).or(o.usual)
}

fn item(o: &settings::Shown, entry: &catalog::Entry) -> Item {
    let choices = o.def.choices;
    let is = |i: usize, value: f64| (choices[i].value - value).abs() < 1e-4;
    let text = |value: Option<f64>| match value {
        None => "Game".to_owned(),
        Some(v) => match (0..choices.len()).find(|&i| is(i, v)) {
            Some(i) => catalog::text(entry.key, choices[i].text),
            // (An environment variable may say what no choice does.)
            None if choices[0].text.ends_with('%') => format!("{:.0}%", v * 100.0),
            None => format!("{}", (v * 1000.0).round() / 1000.0),
        },
    };
    let value = now(o);
    let base = Item {
        key: entry.key,
        label: entry.label,
        about: entry.about.into(),
        is: Is::Fixed,
        value: text(value),
        usual: text(o.usual),
        changed: o.pick.is_some_and(|i| o.usual.is_none_or(|usual| !is(i, usual))),
        applies: match (o.next_start, o.def.when) {
            (Some(_), _) | (None, When::Start(_)) => NEXT_START,
            (None, When::Now) => "Now",
            (None, When::Reset) => "Now, the picture resets once",
        },
        tag: None,
        note: None,
    };
    if o.def.at_launch() {
        let value = settings::output().map_or(base.value.clone(), |(w, h)| catalog::text(entry.key, &format!("{w}x{h}")));
        return Item { value, changed: false, ..base };
    }
    if let Some((_, by)) = o.fixed {
        let about = format!("{} The environment variable {by} fixes this value.", entry.about);
        return Item { about, changed: false, tag: Some("Environment".into()), ..base };
    }
    let this = |i: usize| value.is_some_and(|value| is(i, value));
    // (What this program does not have can be left, and not be chosen again.)
    let order: Vec<_> = entry.order(o.def).into_iter().filter(|&i| settings::there_is(o.def, choices[i].value) || this(i)).collect();
    let far = |&i: &usize| value.map_or(0.0, |value| (choices[i].value - value).abs());
    let at = value.and_then(|_| (0..order.len()).min_by(|&a, &b| far(&order[a]).total_cmp(&far(&order[b]))));
    let of = order.into_iter().map(|i| (i, catalog::text(entry.key, choices[i].text))).collect();
    let began = o.next_start.map(|began| began.map(|i| choices[i].value).or(o.usual)).filter(|began| *began != value);
    let absent = value.is_some_and(|value| !settings::there_is(o.def, value));
    let tag = if absent { Some(Tag { text: "Not available".into(), warn: true }) } else { began.map(|_| NEXT_START.into()) };
    let note = began.map(|began| format!("This run: {}", text(began)));
    Item { is: Is::One { of, at, look: entry.look(o.def) }, tag, note, ..base }
}

/// Where a panel lies in the picture, and how many of its pixels there are to one of its units.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Fit {
    at: [u32; 2],
    scale: f32,
}

impl Fit {
    fn at(picture: [u32; 2], size: Size, scale: f32, place: impl Fn([u32; 2]) -> [u32; 2]) -> Fit {
        let own = [size.width, size.height].map(|side| (side * scale).round().max(1.0) as u32);
        Fit { at: place([0, 1].map(|i| picture[i].saturating_sub(own[i]))), scale }
    }

    /// The menu covers the picture. `part`: how large everything on it is. And the picture's size in its units.
    fn menu(picture: [u32; 2], part: f32) -> (Fit, Size) {
        let least = larp_overlay::settings::SIZE;
        let [width, height] = picture.map(|side| side.max(1) as f32);
        let scale = (width / least.width).min(height / least.height) * part;
        (Fit { at: [0, 0], scale }, Size::new(width / scale, height / scale))
    }

    /// The figures, at the edge: 0 to 2 along the top from left to right, 3 to 5 along the bottom.
    fn edge([width, height]: [u32; 2], size: Size, part: f32, place: u32) -> Fit {
        // (Its smallest text is 11 pixels high, unless there is no room.)
        let unit = height as f32 / 720.0;
        let inset = (11.0 * unit).round() as u32;
        let room = [width, height].map(|side| side.saturating_sub(2 * inset) as f32);
        let scale = (0.64 * unit * part).max(11.0 / 13.5).min(room[0] / size.width).min(room[1] / size.height);
        Fit::at([width, height], size, scale, |free| {
            [(0, place % 3), (1, place / 3 * 2)].map(|(i, at)| match at {
                0 => inset.min(free[i]),
                1 => free[i] / 2,
                _ => free[i].saturating_sub(inset),
            })
        })
    }

    /// In the middle.
    fn middle([width, height]: [u32; 2], size: Size) -> Fit {
        Fit::at([width, height], size, height as f32 / 720.0, |free| free.map(|n| n / 2))
    }

    /// A word at the top of the picture, in the middle.
    fn top([width, height]: [u32; 2], size: Size) -> Fit {
        let unit = height as f32 / 720.0;
        let scale = (0.64 * unit).max(11.0 / 13.5).min(width as f32 / size.width);
        let gap = (13.0 * unit).round() as u32;
        let below = BELOW.load(Relaxed) * height / 1000;
        Fit::at([width, height], size, scale, |free| [free[0] / 2, (below + gap).min(free[1])])
    }

    /// The place on the panel that a place in the picture is.
    fn point(self, picture: [u32; 2], at: [f32; 2]) -> Point {
        let [x, y] = [0, 1].map(|i| (at[i] * picture[i] as f32 - self.at[i] as f32) / self.scale);
        Point::new(x, y)
    }
}

/// How the panels look: the launcher's colours, if it said which.
fn theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| Theme::parse(&std::env::var("LARP_OVERLAY_THEME").unwrap_or_default()))
}

/// A pad's buttons, as they are printed on it.
fn look(playstation: Option<bool>) -> Option<PadLook> {
    playstation.map(|sony| if sony { PadLook::PlayStation } else { PadLook::Xbox })
}

/// VODKA's version, as `vodka.exe` says it.
fn version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| std::env::var("LARP_VODKA_VERSION").unwrap_or_default())
}

fn part(key: &str) -> f32 {
    settings::value(key).unwrap_or(1.0) as f32
}

/// How much of the panels' background covers, in percent.
fn opacity() -> u32 {
    (part("overlay_opacity") * 100.0).round() as u32
}

fn pane(picture: Picture, at: [u32; 2]) -> Arc<Pane> {
    let texels = picture.pixels.iter().zip(&picture.alpha).map(|(&[r, g, b], &a)| u32::from_le_bytes([b, g, r, a])).collect();
    Arc::new(Pane { at, size: [picture.width, picture.height], texels })
}

/// What the thread has.
#[derive(Default)]
struct Panels {
    menu: Option<Menu>,
    /// Where the menu lies; while the mouse pulls at something on it, where it lay as that began.
    fit: Option<Fit>,
    pads: Pads,
    /// The figures: how much of them is painted, and when they are painted anew.
    figures: u8,
    load: Load,
    next: Option<Instant>,
    /// The panels as they were painted last: the menu, the figures.
    painted: [Option<Arc<Pane>>; 2],
    /// The size of the picture they were painted for.
    picture: [u32; 2],
}

impl Panels {
    /// How often the pads are read while the menu is open.
    const PADS: Duration = Duration::from_millis(12);
    /// How often there are new figures.
    const FIGURES: Duration = Duration::from_millis(250);

    fn run(mut self, heard: &Receiver<Event>) {
        loop {
            let event = if self.menu.is_some() {
                heard.recv_timeout(Self::PADS)
            } else if let Some(next) = self.next {
                heard.recv_timeout(next.saturating_duration_since(Instant::now()))
            } else {
                heard.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            let mut events = match event {
                Ok(event) => vec![event],
                Err(RecvTimeoutError::Timeout) => Vec::new(),
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // All there is by now, and of a way of the mouse only the end: the panels are painted once for it.
            for event in heard.try_iter() {
                if matches!((events.last(), &event), (Some(Event::Mouse(Mouse::Moves, _)), Event::Mouse(Mouse::Moves, _))) {
                    events.pop();
                }
                events.push(event);
            }
            self.turn(events, Instant::now());
        }
    }

    fn turn(&mut self, events: Vec<Event>, now: Instant) {
        let packed = PICTURE.load(Relaxed);
        let picture = [(packed >> 32) as u32, packed as u32];
        let another = std::mem::replace(&mut self.picture, picture) != picture;
        let mut menu_changed = another;
        if open() && self.menu.is_none() {
            let mut menu = Menu::new(leaves());
            menu.pad = look(hustler_input::playstation_pad(false));
            if let Some(first) = settings::trouble().or_else(|| mnk::trouble().into_iter().next()) {
                menu.tells(first);
            }
            self.menu = Some(menu);
            self.pads = Pads::default();
            self.next = None;
            menu_changed = true;
        }
        for event in &events {
            if matches!(event, Event::Figures) {
                let much = usize::from(FIGURES.load(Relaxed));
                // (What the environment says stays in the file as it is; the key counts all the same.)
                if let Err(why) = settings::choose("perf_overlay", (much > 0).then_some(much)) {
                    tracing::info!("panels: the figures are not kept for the next start: {why}");
                }
                if let Some(menu) = &mut self.menu {
                    menu.renew(leaves());
                    menu_changed = true;
                }
            }
        }
        if let Some(menu) = &mut self.menu {
            let mut acts = Vec::new();
            for event in events {
                match event {
                    Event::Key { vk, again } if menu.listens() => {
                        if !again {
                            acts.extend(menu.heard(vk));
                        }
                    }
                    Event::Key { vk, again } => {
                        menu.pad = None;
                        if let Some(what) = wanted(vk, again) {
                            acts.extend(menu.act(what, now));
                            menu_changed = true;
                        }
                    }
                    Event::Mouse(what, at) if !menu.listens() => {
                        if let Some(fit) = self.fit {
                            acts.extend(menu.mouse(what, fit.point(picture, at), now));
                            // (Afterwards: what it points at may move with the names of the buttons.)
                            if !matches!(what, Mouse::Moves) {
                                menu.pad = None;
                            }
                            menu_changed = true;
                        }
                    }
                    Event::Mouse(..) | Event::Figures | Event::Changed => {}
                }
            }
            if !open() {
                // (The key that closes it ends what was begun.)
                acts.extend(menu.settle());
                acts.push(Act::Close);
            }
            if menu.listens() {
                acts.extend(mnk::take_rebind_mouse_vk().map(|vk| menu.heard(vk)).unwrap_or_default());
            }
            if let Some(what) = self.pads.read(Pads::buttons(&hustler_input::pads_now()), now) {
                menu.pad = look(hustler_input::playstation_pad(true));
                // (No button of a pad can be a key.)
                let what = if menu.listens() { menu.heard(0x1b) } else { menu.act(what, now) };
                acts.extend(what);
                menu_changed = true;
            }
            acts.extend(menu.due(now));
            menu_changed |= !acts.is_empty();
            let closes = acts.contains(&Act::Close);
            for act in acts {
                done(menu, act);
            }
            if closes {
                listen(false);
                OPEN.store(false, Relaxed);
                (self.menu, self.fit) = (None, None);
            }
        }
        let much = FIGURES.load(Relaxed);
        let fewer_or_more = std::mem::replace(&mut self.figures, much) != much;
        let wanted = much > 0 || self.menu.is_some();
        let due = wanted && (another || fewer_or_more || self.next.is_none_or(|next| now >= next));
        if !wanted {
            (self.next, self.load) = (None, Load::default());
        }
        if picture[0] == 0 || !(menu_changed || due || fewer_or_more) {
            return;
        }
        if due {
            self.next = Some(now + Self::FIGURES);
            let mut numbers = Figures::of_frames(&render::frames::last_minute());
            numbers.each = Some(render::xefg::each()).filter(|&n| n > 1);
            (numbers.upscaling, numbers.between) = (took::ms(Work::Upscaling), took::ms(Work::Between));
            self.load.fill(&mut numbers, now, much == 3);
            self.painted[1] = (much > 0).then(|| {
                let mut view = numbers.view(much == 3, version());
                view.minimal = much == 1;
                // (The one number is there all the time: it hides half as much.)
                let covers = if view.minimal { opacity() / 2 } else { opacity() };
                let fit = Fit::edge(picture, view.size(), part("panel_scale"), part("panel_position") as u32);
                pane(view.draw_with_opacity(&theme().for_opacity(covers), fit.scale, covers), fit.at)
            });
            if let Some(menu) = &mut self.menu {
                // (The game waits behind its pause menu: how it runs says nothing there.)
                let runs = if FROM_PAUSE.load(Relaxed) {
                    Runs::default()
                } else {
                    Runs { fps: numbers.rate(), memory: numbers.memory_of_card(), limiter: numbers.limiter() }
                };
                menu_changed |= menu.runs != runs;
                menu.runs = runs;
            }
        } else if much == 0 {
            self.painted[1] = None;
        }
        let top = self.painted[1].as_ref().filter(|_| part("panel_position") as u32 == 1);
        BELOW.store(top.map_or(0, |pane| (pane.at[1] + pane.size[1]) * 1000 / picture[1].max(1)), Relaxed);
        if menu_changed {
            self.painted[0] = self.menu.as_mut().map(|menu| {
                // (While the mouse pulls at something, all stays where it is, its own size too.)
                let fit = self.fit.filter(|_| menu.drags() && !another).unwrap_or_else(|| {
                    let (fit, size) = Fit::menu(picture, part("menu_scale"));
                    menu.size = size;
                    fit
                });
                self.fit = Some(fit);
                pane(menu.view(version()).draw(theme(), fit.scale), fit.at)
            });
        }
        let panes: Vec<_> = self.painted.iter().rev().flatten().cloned().collect();
        let any = !panes.is_empty();
        *lock(&PANES) = panes;
        ANY.store(any, Release);
    }
}

/// The next key or button of the mouse is for a control, or not any more.
fn listen(on: bool) {
    LISTENS.store(on, Relaxed);
    mnk::set_capturing_rebind(on);
}

/// Does what the player wanted, and lets the menu say how it went.
fn done(menu: &mut Menu, act: Act) {
    let (key, went) = match act {
        Act::Close => return,
        Act::Listen(on) => return listen(on),
        Act::Told(QUIT) => {
            // (Away with the menu at once: the game takes a second or two to end.)
            OPEN.store(false, Relaxed);
            return crate::system::end("the player wants to quit");
        }
        Act::Set { key, to } if controls::has(key) => (key, controls::set(key, to)),
        Act::Set { key, to } => (key, settings::choose(key, Some(to))),
        Act::Reset(key) if controls::has(key) => (key, controls::reset(key)),
        Act::Reset(key) => (key, settings::choose(key, None)),
        Act::Bind { key, to } => (key, controls::bind(key, to)),
        Act::Told(key) => (key, controls::told(key)),
    };
    if let Err(why) = &went {
        tracing::warn!("panels: {key}: {why}");
    }
    menu.renew(leaves());
    menu.went(key, went);
}

#[cfg(test)]
mod tests {
    use super::menu::Look;
    use super::*;

    #[test]
    fn keys_go_to_the_menu_only_while_it_is_open() {
        assert_eq!((wanted(0x26, true), wanted(0x0d, false), wanted(0x0d, true), wanted(b'W', false)), (Some(Do::Up), Some(Do::Enter), None, None));
        const RIGHT: isize = 1 << 24;
        assert_eq!([which(0x11, 0), which(0x11, RIGHT), which(0x12, RIGHT), which(b'Q'.into(), RIGHT)], [0xa2, 0xa3, 0xa5, b'Q']);
        // (The left and the right one have places of their own on every keyboard.)
        assert_eq!([which(0x10, 0x2a << 16), which(0x10, 0x36 << 16)], [0xa0, 0xa1]);
        // Without the thread nobody would close it again.
        assert!(pressed(F10) && !open() && !pressed(b'W'));
    }

    #[test]
    fn a_press_counts_once_however_short_or_long() {
        let presses = |answers: &[i16]| {
            let mut before = true;
            answers.iter().filter(|&&answer| went_down(&mut before, answer)).count()
        };
        const DOWN: i16 = i16::MIN;
        assert_eq!(presses(&[1, 0, 0]), 0, "from before the start");
        assert_eq!(presses(&[0, DOWN | 1, DOWN, DOWN | 1, 1, 0]), 1, "held, with what the keyboard repeats");
        assert_eq!(presses(&[0, 1, 0, DOWN | 1, 0]), 2, "one between two looks, one seen");
    }

    #[test]
    fn a_pad_goes_through_the_menu() {
        let (mut pads, t) = (Pads::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        assert_eq!(pads.read(pad::A | pad::DOWN, at(0)), None, "held since before the menu");
        assert_eq!(pads.read(pad::A, at(10)), None);
        assert_eq!(pads.read(pad::DOWN, at(20)), Some(Do::Down));
        assert_eq!(pads.read(pad::DOWN, at(300)), None);
        assert_eq!(pads.read(pad::DOWN, at(371)), Some(Do::Down));
        assert_eq!(pads.read(pad::DOWN, at(400)), None);
        assert_eq!(pads.read(pad::DOWN, at(465)), Some(Do::Down));
        assert_eq!(pads.read(pad::DOWN | pad::B, at(470)), Some(Do::Back));
        assert_eq!(pads.read(0, at(480)), None);
        assert_eq!(pads.read(0, at(900)), None);
        let stick = |left_x, left_y| Pads::buttons(&pad::PadState { left_x, left_y, buttons: pad::X, ..Default::default() });
        assert_eq!([stick(0.0, 0.9), stick(-0.7, 0.3), stick(0.5, -0.5)], [pad::X | pad::UP, pad::X | pad::LEFT, pad::X]);
    }

    #[test]
    fn the_last_page_ends_the_game_when_that_is_said_twice() {
        let (mut menu, now) = (Menu::new(vec![Leaf { name: "", lines: Vec::new() }, game()]), Instant::now());
        assert_eq!(menu.act(Do::LeafBefore, now), []);
        assert_eq!(menu.act(Do::Enter, now), []);
        assert_eq!(menu.act(Do::Enter, now), [Act::Told(QUIT)]);
    }

    #[test]
    fn from_the_pause_menu_there_is_everything_but_the_end() {
        let names = |from_pause| {
            FROM_PAUSE.store(from_pause, Relaxed);
            leaves().iter().map(|leaf| leaf.name).collect::<Vec<_>>()
        };
        let (settings, all) = (names(true), names(false));
        assert_eq!((settings.len(), all.last()), (catalog::TABS.len(), Some(&"Game")));
        assert_eq!(settings, all[..settings.len()]);
    }

    /// Every option that does something here is on the menu, once, and with a choice of its own for each step.
    #[test]
    fn the_catalogue_has_every_option_once() {
        let entries: Vec<_> = catalog::TABS.iter().flat_map(|tab| tab.groups).flat_map(|group| group.options).collect();
        let sorted = |mut keys: Vec<&'static str>| (keys.sort_unstable(), keys).1;
        let there = |key: &str| settings::on_the_menu().find(|def| def.key == key);
        let entries: Vec<_> = entries.into_iter().filter(|e| settings::of_this_card(e.key)).collect();
        assert_eq!(sorted(entries.iter().map(|e| e.key).collect()), sorted(settings::on_the_menu().map(|def| def.key).collect()));
        for entry in entries {
            let def = there(entry.key).unwrap();
            assert!((1..=34).contains(&entry.label.chars().count()) && (1..=200).contains(&entry.about.chars().count()), "{}", entry.key);
            let shown = settings::Shown { def, usual: Some(def.choices[0].value), pick: Some(1), fixed: None, next_start: None };
            let item = item(&shown, entry);
            if def.at_launch() {
                assert_eq!(item.is, Is::Fixed);
                continue;
            }
            let Is::One { of, at: Some(at), look } = item.is else { panic!("{}", entry.key) };
            assert!(of[at].0 == 1 && of[at].1 == item.value && item.changed, "{}: {} {of:?}", entry.key, item.value);
            let names: std::collections::HashSet<_> = of.iter().map(|(_, text)| text).collect();
            assert!(names.len() == of.len() && (look != Look::Switch || of[1].1 == "On"), "{}: {of:?}", entry.key);
        }
    }

    #[test]
    fn a_choice_says_when_it_counts_and_what_there_is_not() {
        let entry = |key: &str| catalog::TABS.iter().flat_map(|tab| tab.groups).flat_map(|group| group.options).find(|e| e.key == key).unwrap();
        let shown = |key: &str, usual, pick, began| settings::Shown {
            def: settings::on_the_menu().find(|def| def.key == key).unwrap(),
            usual: Some(usual),
            pick,
            fixed: None,
            next_start: Some(began),
        };
        let texts = |item: &Item| if let Is::One { of, .. } = &item.is { of.iter().map(|(_, text)| text.clone()).collect() } else { Vec::new() };
        // Of the upscalers these are here; another that stands in the file is shown, and said not to be there.
        let here = if render::nvidia() { vec!["TAAU", "DLSS", "XeSS"] } else { vec!["TAAU", "XeSS"] };
        let xess = item(&shown("upscaler", 0.0, Some(3), Some(3)), entry("upscaler"));
        assert_eq!((texts(&xess), xess.value.as_str(), xess.tag), (here.iter().map(|&name| name.into()).collect(), "XeSS", None));
        let fsr = item(&shown("upscaler", 0.0, Some(2), Some(2)), entry("upscaler"));
        assert!(texts(&fsr).len() == here.len() + 1 && fsr.value == "FSR" && fsr.tag.is_some_and(|tag| tag.warn));
        let more = item(&shown("frame_generation", 0.0, Some(3), Some(1)), entry("frame_generation"));
        assert_eq!((more.applies, more.tag, more.note.as_deref()), (NEXT_START, Some(NEXT_START.into()), Some("This run: 2x")));
        // Back to what it was as the game began, also if only the words for that are others.
        assert_eq!(item(&shown("frame_generation", 0.0, None, Some(0)), entry("frame_generation")).tag, None);
        let fixed = settings::Shown { fixed: Some((0.62, "LARP_CROWD_DENSITY")), ..shown("crowd_density", 1.0, None, None) };
        let fixed = item(&fixed, entry("crowd_density"));
        assert!(fixed.is == Is::Fixed && fixed.value == "62%" && fixed.about.contains("LARP_CROWD_DENSITY"), "{fixed:?}");
    }

    #[test]
    fn the_menu_covers_every_picture() {
        for picture in [[1280, 720], [1280, 800], [1920, 1200], [2560, 1080], [5120, 1440], [3840, 2160], [1024, 768]] {
            for part in [0.75, 1.0, 1.15] {
                let (fit, size) = Fit::menu(picture, part);
                let mut menu = Menu::new(vec![game()]);
                menu.size = size;
                let drawn = menu.view("").draw(theme(), fit.scale);
                assert_eq!((fit.at, [drawn.width, drawn.height]), ([0, 0], picture), "{part}");
                assert!(drawn.alpha.iter().all(|&a| a == 255), "nothing shows through");
                let middle = fit.point(picture, [0.5, 0.5]);
                assert!((middle.x - size.width / 2.0).abs() < 0.01 && (middle.y - size.height / 2.0).abs() < 0.01);
            }
        }
    }

    /// The numbers are those the engine before this one had.
    #[test]
    fn the_panels_lie_where_they_always_have() {
        let size = Size::new(280.0, 100.0);
        let places = [0, 1, 2, 3, 4, 5].map(|place| Fit::edge([1920, 1080], size, 1.0, place));
        assert!((places[0].scale - 0.96).abs() < 1e-5);
        assert_eq!(places.map(|fit| fit.at), [[17, 17], [825, 17], [1634, 17], [17, 967], [825, 967], [1634, 967]]);
        assert!(Fit::edge([640, 360], Size::new(316.0, 900.0), 2.0, 0).scale * 900.0 <= 360.0);
    }

    #[test]
    fn a_picture_becomes_a_pane() {
        let picture = Picture { width: 2, height: 1, pixels: vec![[1, 2, 3], [0; 3]], alpha: vec![200, 0], corner: 0 };
        let pane = pane(picture, [7, 8]);
        assert_eq!((pane.at, pane.size, pane.texels.as_slice()), ([7, 8], [2, 1], [0xc801_0203, 0].as_slice()));
    }
}

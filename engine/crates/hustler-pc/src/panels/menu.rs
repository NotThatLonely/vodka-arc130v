//! The player's settings on a panel: where the choice stands, what a key, a pad or the mouse does to it, and what the panel shows
//! ([`SettingsView`]; how that looks is `larp-overlay`'s). What comes of a change is not done here: every turn is answered with what is to be done
//! ([`Act`]).
use std::time::{Duration, Instant};

use larp_overlay::settings::{Control, Hint, Info, PadLook, Row, Setting, Status, Tag, Target};
use larp_overlay::{Limiter, Point, SettingsView, Size, Vram};

/// A value stands for so long before it counts: whoever goes through many of them means the last one.
const RESTS: Duration = Duration::from_millis(400);
/// How far a notch of the wheel moves the list.
const NOTCH: f32 = 100.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Look {
    Switch,
    Slider,
    Steps,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Is {
    /// One of several, from left to right: the number each has where it comes from, and its text. And which it is.
    One { of: Vec<(usize, String)>, at: Option<usize>, look: Look },
    /// A key, or a button of the mouse.
    Key,
    /// It does something when it is told to, twice: what, in a word.
    Does(&'static str),
    /// It is not changed here.
    Fixed,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Item {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) about: String,
    pub(super) is: Is,
    pub(super) value: String,
    /// What it is if nobody changes it.
    pub(super) usual: String,
    pub(super) changed: bool,
    /// When a change counts.
    pub(super) applies: &'static str,
    pub(super) tag: Option<Tag>,
    /// What else there is to say of it.
    pub(super) note: Option<String>,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Line {
    Head { title: &'static str, note: Option<&'static str>, major: bool },
    Item(Item),
}

/// One of the menu's pages.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Leaf {
    pub(super) name: &'static str,
    pub(super) lines: Vec<Line>,
}

impl Leaf {
    fn item(&self, at: usize) -> Option<&Item> {
        match self.lines.get(at)? {
            Line::Item(item) => Some(item),
            Line::Head { .. } => None,
        }
    }

    fn find(&self, key: &str) -> Option<usize> {
        (0..self.lines.len()).find(|&i| self.item(i).is_some_and(|item| item.key == key))
    }

    fn first(&self) -> usize {
        (0..self.lines.len()).find(|&i| self.item(i).is_some()).unwrap_or(0)
    }
}

/// What the player wants of the menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Do {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Back,
    LeafBefore,
    LeafAfter,
    /// As if it had never been changed.
    Reset,
}

/// What the mouse does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mouse {
    Moves,
    Down,
    Up,
    /// So many notches down the page.
    Wheel(f32),
}

/// What comes of it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Act {
    /// A setting gets another value: its number in [`Is::One`].
    Set { key: &'static str, to: usize },
    /// ... or the one it has in the beginning, a key as well.
    Reset(&'static str),
    /// A control gets a key; none: it has none any more.
    Bind { key: &'static str, to: Option<u8> },
    /// An [`Is::Does`] was told to.
    Told(&'static str),
    /// The next key is for a control, whatever it is; or not any more.
    Listen(bool),
    Close,
}

const ESCAPE: u8 = 0x1b;
const DELETE: u8 = 0x2e;

/// What the panel says of the game.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Runs {
    pub(super) fps: Option<f32>,
    pub(super) memory: Option<Vram>,
    pub(super) limiter: Option<Limiter>,
}

/// What the mouse has hold of.
#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Slider(&'static str),
    Bar,
}

pub(super) struct Menu {
    leaves: Vec<Leaf>,
    leaf: usize,
    /// For each leaf: the line the player is at, and how far the page is moved.
    places: Vec<(usize, f32)>,
    /// The item the player is at has got another value, and nobody knows of it yet: since when.
    changed: Option<Instant>,
    listening: bool,
    /// The [`Is::Does`] the player is at was told to once.
    armed: bool,
    said: Option<Status>,
    hover: Option<Target>,
    drag: Option<Drag>,
    pub(super) runs: Runs,
    /// The picture it covers, in the panel's units.
    pub(super) size: Size,
    /// The pad in the player's hands.
    pub(super) pad: Option<PadLook>,
}

impl Menu {
    pub(super) fn new(leaves: Vec<Leaf>) -> Menu {
        let places = leaves.iter().map(|leaf| (leaf.first(), 0.0)).collect();
        let (changed, said, hover, drag) = (None, None, None, None);
        let (size, pad) = (larp_overlay::settings::SIZE, None);
        Menu { leaves, leaf: 0, places, changed, listening: false, armed: false, said, hover, drag, runs: Runs::default(), size, pad }
    }

    /// The settings as they are by now. The player stays where they are.
    pub(super) fn renew(&mut self, leaves: Vec<Leaf>) {
        for ((new, old), place) in leaves.iter().zip(&self.leaves).zip(&mut self.places) {
            let same = old.item(place.0).and_then(|item| new.find(item.key));
            place.0 = same.unwrap_or_else(|| new.first());
        }
        self.leaves = leaves;
        self.changed = None;
    }

    /// How it went with a change.
    pub(super) fn went(&mut self, key: &str, how: Result<(), String>) {
        let item = self.leaves.iter().find_map(|leaf| leaf.item(leaf.find(key)?));
        let (text, problem) = match (how, item) {
            (Err(why), item) => (format!("{}: {why}", item.map_or(key, |item| item.label)), true),
            (Ok(()), Some(item)) if matches!(item.is, Is::Does(_)) => (format!("{}: done.", item.label), false),
            (Ok(()), Some(item)) => {
                let later = if item.applies == NEXT_START && item.tag.is_some() { ", from the next start" } else { "" };
                (format!("{}: {}{later}", item.label, item.value), false)
            }
            (Ok(()), None) => return,
        };
        self.said = Some(Status { text, problem });
    }

    /// Something is wrong that the player should know of.
    pub(super) fn tells(&mut self, wrong: String) {
        self.said = Some(Status { text: wrong, problem: true });
    }

    /// The next key is for a control.
    pub(super) fn listens(&self) -> bool {
        self.listening
    }

    /// The mouse has hold of something.
    pub(super) fn drags(&self) -> bool {
        self.drag.is_some()
    }

    fn here(&self) -> Option<&Item> {
        self.leaves.get(self.leaf)?.item(self.places.get(self.leaf)?.0)
    }

    fn item(&mut self) -> Option<&mut Item> {
        let at = self.places.get(self.leaf)?.0;
        match self.leaves.get_mut(self.leaf)?.lines.get_mut(at)? {
            Line::Item(item) => Some(item),
            Line::Head { .. } => None,
        }
    }

    /// The value that nobody knows of yet, if it has stood long enough.
    pub(super) fn due(&mut self, now: Instant) -> Option<Act> {
        self.changed.filter(|&since| now.saturating_duration_since(since) >= RESTS)?;
        self.settle()
    }

    /// ... or at once.
    pub(super) fn settle(&mut self) -> Option<Act> {
        self.changed.take()?;
        let item = self.here()?;
        let Is::One { of, at, .. } = &item.is else { return None };
        Some(Act::Set { key: item.key, to: of.get((*at)?)?.0 })
    }

    /// The player goes on from the item they are at.
    fn leave(&mut self) -> Option<Act> {
        (self.said, self.armed, self.drag) = (None, false, None);
        self.settle()
    }

    pub(super) fn act(&mut self, what: Do, now: Instant) -> Vec<Act> {
        if self.drag.is_some() && what != Do::Back {
            return Vec::new();
        }
        self.hover = None;
        let mut acts = Vec::new();
        match what {
            Do::Up | Do::Down => {
                acts.extend(self.leave());
                self.go(what == Do::Down);
            }
            Do::LeafBefore | Do::LeafAfter => {
                let n = self.leaves.len().max(1);
                acts.extend(self.turn_to((self.leaf + if what == Do::LeafAfter { 1 } else { n - 1 }) % n));
            }
            Do::Back => {
                acts.extend(self.leave());
                acts.push(Act::Close);
            }
            Do::Left => self.step(|at, _| at.saturating_sub(1), now),
            Do::Right => self.step(|at, last| (at + 1).min(last), now),
            Do::Enter => acts.extend(self.press(now)),
            Do::Reset => acts.extend(self.reset()),
        }
        if !matches!(what, Do::LeafBefore | Do::LeafAfter | Do::Back) {
            self.reveal();
        }
        acts
    }

    fn turn_to(&mut self, leaf: usize) -> Option<Act> {
        if leaf == self.leaf {
            return None;
        }
        let act = self.leave();
        (self.leaf, self.hover) = (leaf, None);
        act
    }

    fn go(&mut self, down: bool) {
        let (Some(leaf), Some(place)) = (self.leaves.get(self.leaf), self.places.get_mut(self.leaf)) else { return };
        let n = leaf.lines.len();
        let step = if down { 1 } else { n.saturating_sub(1) };
        place.0 = (1..=n).map(|i| (place.0 + i * step) % n).find(|&i| leaf.item(i).is_some()).unwrap_or(0);
    }

    /// The page moves so far that the item the player is at is seen.
    fn reveal(&mut self) {
        let view = self.view("");
        let scroll = view.scroll_to(view.selected);
        if let Some(place) = self.places.get_mut(self.leaf) {
            place.1 = scroll;
        }
    }

    /// The item the player is at gets the value that `to` makes of the number of the one it has and of the last.
    fn step(&mut self, to: impl FnOnce(usize, usize) -> usize, now: Instant) {
        let Some(item) = self.item() else { return };
        let Is::One { of, at, .. } = &mut item.is else { return };
        let Some(last) = of.len().checked_sub(1) else { return };
        let next = at.map_or(0, |at| to(at, last).min(last));
        if *at != Some(next) {
            *at = Some(next);
            item.value.clone_from(&of[next].1);
            (self.changed, self.said) = (Some(now), None);
        }
    }

    fn press(&mut self, now: Instant) -> Option<Act> {
        let item = self.here()?;
        let key = item.key;
        match item.is {
            Is::One { look: Look::Switch, .. } => {
                self.step(|at, last| last - at, now);
                None
            }
            Is::Key => {
                (self.listening, self.said) = (true, None);
                Some(Act::Listen(true))
            }
            Is::Does(_) => {
                self.armed = !self.armed;
                self.said = None;
                (!self.armed).then_some(Act::Told(key))
            }
            Is::One { .. } | Is::Fixed => None,
        }
    }

    fn reset(&mut self) -> Option<Act> {
        let item = self.here().filter(|item| matches!(item.is, Is::One { .. } | Is::Key))?;
        let key = item.key;
        self.changed = None;
        Some(Act::Reset(key))
    }

    /// The key that was waited for: a key's or a mouse button's number.
    pub(super) fn heard(&mut self, vk: u8) -> Vec<Act> {
        self.listening = false;
        let mut acts = vec![Act::Listen(false)];
        match (self.here().map(|item| item.key), vk) {
            (_, ESCAPE) => self.said = Some(Status { text: "Rebind cancelled.".into(), problem: false }),
            (Some(key), DELETE) => acts.push(Act::Bind { key, to: None }),
            (Some(key), vk) => acts.push(Act::Bind { key, to: Some(vk) }),
            (None, _) => {}
        }
        acts
    }

    /// The mouse, at a place on the panel.
    pub(super) fn mouse(&mut self, what: Mouse, at: Point, now: Instant) -> Vec<Act> {
        let view = self.view("");
        if let Some(drag) = self.drag {
            if !matches!(what, Mouse::Wheel(_)) {
                match drag {
                    Drag::Slider(key) if self.here().is_some_and(|item| item.key == key) => {
                        self.slide(view.slider_fraction(view.selected, at), now);
                    }
                    Drag::Slider(_) => self.drag = None,
                    Drag::Bar => self.scroll(&view, view.scroll_at(at)),
                }
            }
            if what != Mouse::Up {
                return Vec::new();
            }
            (self.drag, self.hover) = (None, None);
            return self.settle().into_iter().collect();
        }
        if let Mouse::Wheel(notches) = what {
            self.scroll(&view, view.scroll + notches * NOTCH);
            return Vec::new();
        }
        if what == Mouse::Up {
            return Vec::new();
        }
        let target = view.target(at);
        // (A whole control lights up, whatever place on it is meant.)
        self.hover = target.map(|target| match target {
            Target::Slider(i, _) => Target::Slider(i, 0.0),
            Target::Scrollbar(_) => Target::Scrollbar(0.0),
            other => other,
        });
        let mut acts = Vec::new();
        let row = match target {
            Some(Target::Row(i) | Target::Previous(i) | Target::Next(i) | Target::Switch(i) | Target::Press(i) | Target::Slider(i, _)) => Some(i),
            _ => None,
        };
        if let Some(i) = row
            && self.places[self.leaf].0 != i
            && self.leaves[self.leaf].item(i).is_some()
        {
            acts.extend(self.leave());
            self.places[self.leaf].0 = i;
        }
        let (Mouse::Down, Some(target)) = (what, target) else { return acts };
        match target {
            Target::Tab(leaf) => acts.extend(self.turn_to(leaf)),
            Target::Close => {
                acts.extend(self.leave());
                acts.push(Act::Close);
            }
            Target::Previous(_) => self.step(|at, _| at.saturating_sub(1), now),
            Target::Next(_) => self.step(|at, last| (at + 1).min(last), now),
            Target::Switch(_) | Target::Press(_) => acts.extend(self.press(now)),
            Target::Reset => acts.extend(self.reset()),
            Target::Slider(_, fraction) => {
                self.drag = self.here().map(|item| Drag::Slider(item.key));
                self.slide(fraction, now);
            }
            Target::Scrollbar(scroll) => {
                self.drag = Some(Drag::Bar);
                self.scroll(&view, scroll);
            }
            Target::Row(_) => {}
        }
        acts
    }

    fn slide(&mut self, fraction: f32, now: Instant) {
        self.step(|_, last| (fraction.clamp(0.0, 1.0) * last as f32).round() as usize, now);
    }

    fn scroll(&mut self, view: &SettingsView, to: f32) {
        let to = to.clamp(0.0, view.scroll_most());
        if to != view.scroll {
            self.places[self.leaf].1 = to;
            self.hover = None;
        }
    }

    /// The panel. (`version`: VODKA's.)
    pub(super) fn view(&self, version: &str) -> SettingsView {
        let empty = Leaf { name: "", lines: Vec::new() };
        let leaf = self.leaves.get(self.leaf).unwrap_or(&empty);
        let (at, scroll) = self.places.get(self.leaf).copied().unwrap_or_default();
        let rows = leaf.lines.iter().enumerate().map(|(i, line)| match line {
            Line::Head { title, note, major } => Row::Heading { title: (*title).into(), note: note.map(Into::into), major: *major },
            Line::Item(item) => Row::Setting(self.setting(item, i == at)),
        });
        let here = leaf.item(at);
        let status = match &self.said {
            _ if self.listening => Some(Status { text: "Press a key or Mouse1 to Mouse5.".into(), problem: false }),
            Some(said) => Some(said.clone()),
            None => here.and_then(|item| item.note.clone()).map(|text| Status { text, problem: false }),
        };
        let mut view = SettingsView {
            size: self.size,
            pad: self.pad,
            version: version.into(),
            tabs: self.leaves.iter().map(|leaf| leaf.name.into()).collect(),
            tab: self.leaf,
            limiter: self.runs.limiter.clone(),
            fps: self.runs.fps,
            vram: self.runs.memory.clone(),
            rows: rows.collect(),
            selected: at,
            scroll,
            info: here.map(info).unwrap_or_default(),
            status,
            hints: self.hints(),
            hover: self.hover,
        };
        view.scroll = view.scroll.min(view.scroll_most());
        view
    }

    fn setting(&self, item: &Item, here: bool) -> Setting {
        let value = item.value.clone();
        let control = match &item.is {
            Is::One { at, look: Look::Switch, .. } => Control::Switch(*at == Some(1)),
            Is::One { of, at, look } => {
                let (index, count) = (at.unwrap_or(0), of.len());
                match look {
                    Look::Slider => Control::Slider { value, fraction: index as f32 / count.saturating_sub(1).max(1) as f32 },
                    _ => Control::Stepper { value, index, count },
                }
            }
            Is::Key if here && self.listening => Control::Key { text: "Press a key".into(), listening: true },
            Is::Key => Control::Key { text: value, listening: false },
            Is::Does(what) if here && self.armed => Control::Button(format!("Press again to {}", what.to_lowercase())),
            Is::Does(what) => Control::Button((*what).into()),
            Is::Fixed => Control::Fixed(value),
        };
        Setting { label: item.label.into(), control, changed: item.changed, tag: item.tag.clone() }
    }

    fn hints(&self) -> Vec<Hint> {
        let hint = |action: &str, key: &str, button, does, on| Hint { action: action.into(), key: key.into(), button, does, on };
        if self.listening {
            return vec![hint("Clear", "Del", None, None, true), hint("Cancel", "Esc", Some(1), None, true)];
        }
        let here = self.here();
        let reset = here.is_some_and(|item| item.changed && !matches!(item.is, Is::Does(_) | Is::Fixed));
        let mut hints = vec![hint("Restore default", "Del", Some(2), Some(Target::Reset), reset)];
        if here.is_some_and(|item| matches!(item.is, Is::Key | Is::Does(_) | Is::One { look: Look::Switch, .. })) {
            hints.push(hint("Select", "Enter", Some(0), None, true));
        }
        hints.push(hint("Back", "Esc", Some(1), Some(Target::Close), true));
        hints
    }
}

pub(super) const NEXT_START: &str = "Next start";

fn info(item: &Item) -> Info {
    let facts = match item.is {
        Is::One { .. } | Is::Key => vec![("Applies".into(), item.applies.into()), ("Default".into(), item.usual.clone())],
        Is::Does(_) | Is::Fixed => Vec::new(),
    };
    Info { title: item.label.into(), notice: None, about: item.about.clone(), facts }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &'static str, value: &str, is: Is) -> Line {
        let (value, usual) = (value.into(), "usual".into());
        let about = format!("about {key}");
        Line::Item(Item { key, label: key, about, is, value, usual, changed: false, applies: "Now", tag: None, note: None })
    }

    fn one(key: &'static str, n: usize, look: Look) -> Line {
        // (Their numbers are others than their places.)
        let of = (0..n).map(|i| (10 + i, format!("{key}{i}"))).collect();
        item(key, &format!("{key}0"), Is::One { of, at: Some(0), look })
    }

    fn head(title: &'static str) -> Line {
        Line::Head { title, note: None, major: false }
    }

    const MANY: [&str; 16] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p"];

    fn menu() -> Menu {
        let keys = vec![head("Keys"), item("Jump", "Space", Is::Key), item("all", "", Is::Does("Reset")), item("set", "on", Is::Fixed)];
        let mut many = vec![head("First")];
        many.extend(MANY.iter().map(|&k| one(k, 3, Look::Steps)));
        many.insert(3, head("Second"));
        let looks = vec![head("Looks"), one("slider", 11, Look::Slider), one("switch", 2, Look::Switch)];
        Menu::new(vec![Leaf { name: "Many", lines: many }, Leaf { name: "Keys", lines: keys }, Leaf { name: "Looks", lines: looks }])
    }

    fn key(m: &Menu) -> &'static str {
        m.here().unwrap().key
    }

    fn control(m: &Menu, of: &str) -> Control {
        let found = m.view("").rows.into_iter().find_map(|row| match row {
            Row::Setting(s) if s.label == of => Some(s.control),
            _ => None,
        });
        found.unwrap()
    }

    /// Somewhere on the panel where the mouse means that.
    fn place(m: &Menu, wanted: impl Fn(Target) -> bool) -> Point {
        let view = m.view("");
        let size = larp_overlay::settings::SIZE;
        let all = (0..size.height as i32).flat_map(|y| (0..size.width as i32).map(move |x| Point::new(x as f32, y as f32)));
        all.into_iter().find(|&at| view.target(at).is_some_and(&wanted)).expect("nothing there")
    }

    #[test]
    fn a_value_counts_once_it_stands_or_the_player_goes_on() {
        let (mut m, t) = (menu(), Instant::now());
        let later = |ms| t + Duration::from_millis(ms);
        assert_eq!(key(&m), "a", "no heading is chosen");
        assert_eq!(m.act(Do::Left, t), []);
        assert!(m.changed.is_none(), "there is nothing before the first");
        assert_eq!(m.act(Do::Right, t), []);
        assert_eq!(m.act(Do::Right, later(200)), []);
        assert_eq!(control(&m, "a"), Control::Stepper { value: "a2".into(), index: 2, count: 3 });
        assert_eq!(m.due(later(400)), None, "not that long since the last key");
        assert_eq!(m.due(later(600)), Some(Act::Set { key: "a", to: 12 }));
        assert_eq!((m.due(later(9000)), m.changed.is_some()), (None, false));
        // It ends at the last one; and whoever goes on has made up their mind.
        assert_eq!(m.act(Do::Right, later(1000)), []);
        assert!(m.changed.is_none());
        m.act(Do::Left, later(1100));
        assert_eq!(m.act(Do::Down, later(1200)), [Act::Set { key: "a", to: 11 }]);
        m.act(Do::Right, later(1300));
        assert_eq!(m.act(Do::Back, later(1400)), [Act::Set { key: "b", to: 11 }, Act::Close]);
        // The way back to the beginning, without the value nobody knows of yet.
        m.act(Do::Right, later(1500));
        assert_eq!(m.act(Do::Reset, later(1600)), [Act::Reset("b")]);
        assert!(m.changed.is_none());
    }

    #[test]
    fn the_page_moves_along_and_headings_are_passed_over() {
        let (mut m, t) = (menu(), Instant::now());
        let seen: Vec<_> = (0..17).map(|_| (key(&m), m.act(Do::Down, t)).0).collect();
        assert_eq!((seen[..16].to_vec(), seen[16]), (MANY.to_vec(), "a"), "the first follows the last");
        m.act(Do::Up, t);
        m.act(Do::Up, t);
        let view = m.view("");
        assert!(key(&m) == "p" && view.scroll > 0.0 && view.scroll == view.scroll_most(), "{}", view.scroll);
        // Fewer of them, and in other places: the player stays with what they were at, or begins anew.
        m.act(Do::Down, t);
        m.act(Do::Down, t);
        let mut fewer = menu().leaves;
        fewer[0].lines.remove(1);
        m.renew(fewer.clone());
        assert_eq!(key(&m), "b");
        fewer[0].lines.truncate(1);
        m.renew(fewer);
        assert!(m.here().is_none() && m.act(Do::Down, t).is_empty() && m.act(Do::Right, t).is_empty() && m.act(Do::Reset, t).is_empty());
        let mut none = Menu::new(Vec::new());
        assert!(none.act(Do::LeafAfter, t).is_empty() && none.act(Do::Down, t).is_empty());
    }

    #[test]
    fn a_control_gets_the_next_key() {
        let (mut m, t) = (menu(), Instant::now());
        m.act(Do::LeafAfter, t);
        assert_eq!(m.act(Do::Right, t), [], "only Enter begins that");
        assert_eq!(m.act(Do::Enter, t), [Act::Listen(true)]);
        assert!(m.listens() && matches!(control(&m, "Jump"), Control::Key { listening: true, .. }));
        assert_eq!(m.view("").hints.last().unwrap().action, "Cancel");
        assert_eq!(m.heard(b'E'), [Act::Listen(false), Act::Bind { key: "Jump", to: Some(b'E') }]);
        assert!(!m.listens());
        m.act(Do::Enter, t);
        assert_eq!(m.heard(DELETE), [Act::Listen(false), Act::Bind { key: "Jump", to: None }]);
        m.act(Do::Enter, t);
        assert_eq!(m.heard(ESCAPE), [Act::Listen(false)]);
        assert_eq!(m.act(Do::Reset, t), [Act::Reset("Jump")]);
        // Everything goes only if that is said twice, one after the other.
        m.act(Do::Down, t);
        assert_eq!(m.act(Do::Enter, t), []);
        assert_eq!(control(&m, "all"), Control::Button("Press again to reset".into()));
        m.act(Do::Down, t);
        assert!([Do::Right, Do::Enter, Do::Reset].iter().all(|&what| m.act(what, t).is_empty()), "what the environment says stays");
        m.act(Do::Up, t);
        assert_eq!(m.act(Do::Enter, t), []);
        assert_eq!(m.act(Do::Enter, t), [Act::Told("all")]);
        // The last page is followed by the first.
        m.act(Do::LeafAfter, t);
        m.act(Do::LeafAfter, t);
        assert_eq!(key(&m), "a");
        m.act(Do::LeafBefore, t);
        assert_eq!(key(&m), "slider");
    }

    #[test]
    fn what_came_of_a_change_is_said_until_the_player_goes_on() {
        let (mut m, t) = (menu(), Instant::now());
        let says = |m: &Menu| m.view("").status.map(|s| (s.text, s.problem));
        let Some(Line::Item(a)) = m.leaves[0].lines.get_mut(1) else { panic!() };
        (a.applies, a.tag, a.note) = (NEXT_START, Some("Next start".into()), Some("This run: a1".into()));
        assert_eq!(says(&m), Some(("This run: a1".into(), false)));
        m.went("a", Err("the disk is full".into()));
        assert_eq!(says(&m), Some(("a: the disk is full".into(), true)));
        m.went("a", Ok(()));
        assert_eq!(says(&m), Some(("a: a0, from the next start".into(), false)));
        m.act(Do::Down, t);
        assert_eq!(says(&m), None);
        m.went("b", Ok(()));
        assert_eq!(says(&m), Some(("b: b0".into(), false)));
    }

    #[test]
    fn the_mouse_does_what_it_points_at() {
        let (mut m, t) = (menu(), Instant::now());
        // Whatever it is over is chosen; the arrows of a value are pressed.
        let next = place(&m, |target| target == Target::Next(5));
        assert_eq!(m.mouse(Mouse::Moves, next, t), []);
        assert_eq!((m.places[0].0, m.view("").hover), (5, Some(Target::Next(5))));
        assert_eq!(m.mouse(Mouse::Down, next, t), []);
        assert_eq!(m.mouse(Mouse::Up, next, t), []);
        let row = place(&m, |target| target == Target::Row(2));
        assert_eq!(m.mouse(Mouse::Moves, row, t), [Act::Set { key: "d", to: 11 }]);
        // The wheel moves the page and nothing else.
        assert_eq!(m.mouse(Mouse::Wheel(1.0), row, t), []);
        assert!(m.view("").scroll == NOTCH.min(m.view("").scroll_most()) && m.view("").hover.is_none());
        m.mouse(Mouse::Wheel(-9.0), row, t);
        assert_eq!((m.view("").scroll, key(&m)), (0.0, "b"));
        // A page's name, a slider that is pulled beyond its end, a switch, and the way out.
        let tab = place(&m, |target| target == Target::Tab(2));
        m.mouse(Mouse::Down, tab, t);
        m.mouse(Mouse::Up, tab, t);
        let slider = place(&m, |target| matches!(target, Target::Slider(1, f) if f > 0.45));
        m.mouse(Mouse::Down, slider, t);
        assert!(m.drags() && matches!(control(&m, "slider"), Control::Slider { fraction, .. } if (0.4..=0.6).contains(&fraction)));
        assert_eq!(m.mouse(Mouse::Moves, Point::new(5000.0, 0.0), t), []);
        assert_eq!(m.act(Do::Down, t), [], "the mouse has it");
        assert_eq!(m.mouse(Mouse::Up, Point::new(5000.0, 0.0), t), [Act::Set { key: "slider", to: 20 }]);
        assert!(!m.drags());
        let switch = place(&m, |target| target == Target::Switch(2));
        m.mouse(Mouse::Down, switch, t);
        assert_eq!(control(&m, "switch"), Control::Switch(true));
        // Back to the beginning: only what was changed has that on offer.
        assert!(!m.view("").hints[0].on);
        m.item().unwrap().changed = true;
        let reset = place(&m, |target| target == Target::Reset);
        assert_eq!(m.mouse(Mouse::Down, reset, t), [Act::Reset("switch")]);
        m.mouse(Mouse::Up, reset, t);
        m.mouse(Mouse::Down, switch, t);
        let close = place(&m, |target| target == Target::Close);
        assert_eq!(m.mouse(Mouse::Down, close, t), [Act::Set { key: "switch", to: 10 }, Act::Close]);
    }
}

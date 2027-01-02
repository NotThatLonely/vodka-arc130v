//! Coordinates are in panel units. List rows stay in content coordinates
//! until visible_rows translates them for both drawing and pointer input.
//! Where things are is measured on the game's own settings page.

use super::{Control, Hint, Info, Row, Setting, SettingsView, Target};
use crate::text::{fit, measure, wrap, Face, TextStyle};
use crate::{Point, Rect, Size};

const EDGE: f32 = 22.0;
pub(super) const TAB: TextStyle = TextStyle::new(Face::Narrow, 19.0);
pub(super) const TITLE: TextStyle = TextStyle::new(Face::Narrow, 26.0);
pub(super) const HINT: TextStyle = TextStyle::new(Face::Narrow, 19.0);
pub(super) const NOTE: TextStyle = TextStyle::new(Face::Regular, 14.5);
pub(super) const VALUE: TextStyle = TextStyle::new(Face::Regular, 17.0);
pub(super) const BODY: TextStyle = TextStyle::new(Face::Regular, 17.0);
pub(super) const LABEL: TextStyle = VALUE;
pub(super) const TAG: TextStyle = TextStyle::new(Face::SemiBold, 12.5);
pub(super) const CAP: TextStyle = TextStyle::new(Face::Bold, 12.0);

/// Where the parts of the panel are, for its size.
pub(super) struct Places {
    pub logo: Rect,
    pub tabs: Rect,
    pub list: Rect,
    pub track: Rect,
    /// The column on the right: how the game runs, and below that about the selected setting.
    pub runs: Rect,
    pub info: Rect,
    /// The number of the selected setting, and what just happened.
    pub count: Rect,
    /// The hints.
    pub foot: Rect,
}

impl Places {
    pub fn of(size: Size) -> Self {
        // On a screen wider than 16:9 everything stays in the middle.
        let width = size.width.min(size.height * 16.0 / 9.0);
        let left = (size.width - width) / 2.0;
        let (x, right) = (left + EDGE, left + width - EDGE);
        let side = left + width * 0.615;
        let list = Rect::new(x, 116.0, width * 0.488, size.height - 88.0 - 116.0);
        // Its title is level with the first setting, below the heading of the list.
        let info = list.y + FIRST_HEADING + NOTE_ABOVE + ROW_HEIGHT / 2.0 - TITLE_MIDDLE;
        Self {
            logo: Rect::new(x, 17.0, 28.0, 28.0),
            tabs: Rect::new(x, 51.0, side - 24.0 - x, 24.0),
            list,
            track: Rect::new(list.right() + 1.0, list.y, 14.0, list.height),
            runs: Rect::new(side, 16.0, right - side, 84.0),
            info: Rect::new(side, info, right - side, list.bottom() - info),
            count: Rect::new(x, size.height - 76.0, side - 24.0 - x, 28.0),
            foot: Rect::new(x, size.height - 43.0, right - x, 28.0),
        }
    }
}

/// Room between the tabs and what turns to the one before or after, at either end.
pub(super) const AT_TABS: f32 = 11.0;
/// ... and which those are.
pub(super) const TURNS: [(&str, Option<u8>); 2] = [("PgUp", Some(4)), ("PgDn", Some(5))];

pub(super) fn tabs(view: &SettingsView) -> impl Iterator<Item = (usize, Rect)> + '_ {
    const GAP: f32 = 1.0;
    const SIDES: f32 = 25.0;
    let room = Places::of(view.size).tabs;
    let [before, after] = TURNS.map(|(key, button)| glyph_width(view, key, button) + AT_TABS);
    let mut x = room.x + before;
    let right = room.right() - after;
    // Closer together rather than the last one cut off: every tab stays in sight.
    let names: f32 = view.tabs.iter().map(|name| measure(&caps(name), TAB)).sum();
    let sides = ((right - x - names) / view.tabs.len().max(1) as f32 - GAP).clamp(0.0, SIDES);
    view.tabs.iter().enumerate().map(move |(i, name)| {
        let rect = Rect::new(x, room.y, measure(&caps(name), TAB) + sides, room.height);
        x = rect.right() + GAP;
        (i, rect)
    })
}

/// As the game writes its titles.
pub(super) fn caps(text: &str) -> String {
    text.to_uppercase()
}

pub(super) const ROW_HEIGHT: f32 = 45.6;
pub(super) const NOTE_HEIGHT: f32 = 20.0;
/// How far down the middle of the first heading is, and from there to what follows it.
const FIRST_HEADING: f32 = 22.0;
const NOTE_ABOVE: f32 = 20.0;
/// How far down the middle of the title is in what is said about a setting.
pub(super) const TITLE_MIDDLE: f32 = 16.0;
/// From the list's left end to a label, and from its right end to the controls.
pub(super) const INSET: f32 = 11.0;
const CONTROL_INSET: f32 = 14.0;
/// The list fades out over so much at its lower end, and at its upper one once it has moved.
pub(super) const FADES: [f32; 2] = [14.0, 52.0];

pub(super) struct List {
    at: Rect,
    track: Rect,
    rows: Vec<Line>,
    pub most: f32,
    pub scroll: f32,
}

pub(super) struct Line {
    rect: Rect,
    reveal_from: usize,
    pub notes: Vec<String>,
    pub title_middle: f32,
    pub note_top: f32,
}

impl List {
    pub fn new(view: &SettingsView) -> Self {
        let Places { list: at, track, .. } = Places::of(view.size);
        let mut top = 0.0;
        let mut rows = Vec::with_capacity(view.rows.len());
        let mut reveal_from = 0;
        for (index, row) in view.rows.iter().enumerate() {
            // A section heading and its first group can be consecutive.
            if index > 0 && matches!(view.rows[index - 1], Row::Setting(_)) {
                reveal_from = index;
            }
            let mut notes = Vec::new();
            let (mut title_middle, mut note_top) = (0.0, 0.0);
            let height = match row {
                Row::Setting(_) => ROW_HEIGHT,
                Row::Heading { major, note, .. } => {
                    title_middle = if index == 0 { FIRST_HEADING } else if *major { 52.0 } else { 43.5 };
                    note_top = title_middle + NOTE_ABOVE;
                    if let Some(note) = note {
                        notes = wrap(note, NOTE, at.width - 2.0 * INSET, 8);
                    }
                    note_top + notes.len() as f32 * NOTE_HEIGHT
                }
            };
            let rect = Rect::new(at.x, top, at.width, height);
            rows.push(Line { rect, reveal_from, notes, title_middle, note_top });
            top = rect.bottom();
        }
        let most = (top + FADES[1] - at.height).max(0.0);
        Self { at, track, rows, most, scroll: view.scroll.clamp(0.0, most) }
    }

    pub fn visible_rows(&self) -> impl Iterator<Item = (usize, Rect, &Line)> {
        self.rows.iter().enumerate()
            .skip_while(|(_, line)| line.rect.bottom() <= self.scroll)
            .take_while(|(_, line)| line.rect.y < self.scroll + self.at.height)
            .map(|(i, line)| (i, Rect { y: self.at.y + line.rect.y - self.scroll, ..line.rect }, line))
    }

    pub fn scroll_to(&self, index: usize) -> f32 {
        let Some(line) = self.rows.get(index) else { return self.scroll };
        if line.reveal_from == 0 {
            return 0.0_f32.max(line.rect.bottom() + FADES[1] - self.at.height).min(self.most);
        }
        let top = self.rows[line.reveal_from].rect.y - FADES[0];
        let bottom = line.rect.bottom() + FADES[1] - self.at.height;
        self.scroll.min(top).max(bottom).clamp(0.0, self.most)
    }

    pub fn thumb(&self) -> Option<Rect> {
        if self.most <= 0.0 {
            return None;
        }
        let track = self.track;
        let height = (track.height * self.at.height / (self.at.height + self.most)).max(24.0);
        let y = track.y + self.scroll / self.most * (track.height - height);
        Some(Rect::new(track.x + 4.5, y, 5.0, height))
    }

    pub fn scroll_at(&self, at: Point) -> f32 {
        let Some(thumb) = self.thumb() else { return 0.0 };
        let first = self.track.y + thumb.height / 2.0;
        let last = self.track.bottom() - thumb.height / 2.0;
        let fraction = (at.y - first) / (last - first);
        fraction.clamp(0.0, 1.0) * self.most
    }
}

const STEP_ARROW: f32 = 25.0;
/// From a stepper's arrows to the left: the middles of "4", "/" and "1", and the right end of its value.
pub(super) const OF: [f32; 3] = [23.0, 43.0, 62.0];
pub(super) const VALUE_END: f32 = 80.0;
const SWITCH: [f32; 2] = [41.0, 21.0];
/// Between a switch and its word.
pub(super) const WORD_GAP: f32 = 18.0;
/// Room for a slider's number; "4000 nits" is the widest, and the track stays put during a drag.
pub(super) const READOUT: f32 = 92.0;
const BUTTON_HEIGHT: f32 = 30.0;

/// The arrows of a stepper: back, and on.
pub(super) fn arrows(rect: Rect) -> [Rect; 2] {
    [2.0, 1.0].map(|n| Rect::new(rect.right() - n * STEP_ARROW, rect.y, STEP_ARROW, rect.height))
}

/// Where a control is in a list whose rows end at `right`, in a row with its middle at `middle`.
pub(super) fn control_rect(control: &Control, right: f32, middle: f32) -> Rect {
    let right = right - CONTROL_INSET;
    let place = |x: f32, width: f32, height: f32| Rect::new(x - width, middle - height / 2.0, width, height);
    match control {
        Control::Stepper { value, .. } => {
            place(right, (measure(value, VALUE).ceil() + 1.0).min(190.0) + VALUE_END + 2.0 * STEP_ARROW, 36.0)
        }
        Control::Switch(_) => place(right - 8.0, SWITCH[0], SWITCH[1]),
        Control::Slider { .. } => place(right - READOUT, 120.0, 24.0),
        Control::Key { text, .. } | Control::Button(text) => place(right, button_width(measure(text, VALUE)), BUTTON_HEIGHT),
        Control::Pad { buttons, look, listening } => {
            let inside = if *listening || buttons.is_empty() {
                measure(pad_text(buttons, *listening), VALUE)
            } else {
                crate::pad::row_width(buttons, *look, PAD_ICON, PAD_GAP)
            };
            place(right, button_width(inside), BUTTON_HEIGHT)
        }
        Control::Fixed(text) => place(right - 8.0, (measure(text, VALUE).ceil() + 1.0).min(240.0), BUTTON_HEIGHT),
    }
}

fn button_width(inside: f32) -> f32 {
    (inside + 28.0).clamp(110.0, 260.0)
}

/// How high a button's picture is in a [`Control::Pad`], and the room between two.
pub(super) const PAD_ICON: f32 = 24.0;
pub(super) const PAD_GAP: f32 = 5.0;

/// What a [`Control::Pad`] says instead of pictures.
pub(super) fn pad_text(buttons: &[u8], listening: bool) -> &'static str {
    if listening {
        "Press a button"
    } else if buttons.is_empty() {
        "None"
    } else {
        ""
    }
}

const THUMB: f32 = 2.0;

/// Where the middle of a slider's thumb is.
pub(super) fn thumb_x(rect: Rect, fraction: f32) -> f32 {
    rect.x + THUMB + (rect.width - 2.0 * THUMB) * fraction.clamp(0.0, 1.0)
}

/// The fraction a pointer at `x` means on the slider in `rect`.
pub(super) fn slider_fraction(rect: Rect, x: f32) -> f32 {
    ((x - rect.x - THUMB) / (rect.width - 2.0 * THUMB)).clamp(0.0, 1.0)
}

pub(super) struct Label {
    pub text: String,
    pub tag: Option<Rect>,
    pub dot: Option<Point>,
}

/// A setting's name from `x` on, and what stands beside it, up to what belongs to its control.
pub(super) fn label(setting: &Setting, x: f32, control: Rect) -> Label {
    const TAG_GAP: f32 = 10.0;
    const DOT_GAP: f32 = 9.0;
    let end = control.x - if matches!(setting.control, Control::Switch(_)) { WORD_GAP + measure("Off", VALUE) } else { 0.0 };
    let tag_width = setting.tag.as_ref().map(|s| (measure(&s.text, TAG) + 14.0).min(150.0));
    let extra = tag_width.map_or(0.0, |w| w + TAG_GAP)
        + if setting.changed { DOT_GAP + 2.0 * DOT_RADIUS } else { 0.0 };
    let text = fit(&setting.label, LABEL, end - x - 12.0 - extra);
    let x = x + measure(&text, LABEL);
    let y = control.center().y;
    let tag = tag_width.map(|w| Rect::new(x + TAG_GAP, y - 10.0, w, 20.0));
    let dot = setting.changed.then(|| Point::new(tag.map_or(x, |r| r.right()) + DOT_GAP + DOT_RADIUS, y));
    Label { text, tag, dot }
}

pub(super) const DOT_RADIUS: f32 = 3.0;

/// The size of a button's picture or a key beside a hint.
pub(super) const GLYPH: f32 = 20.0;
pub(super) const GLYPH_GAP: f32 = 7.0;

/// How wide what says which key or button it is.
pub(super) fn glyph_width(view: &SettingsView, key: &str, button: Option<u8>) -> f32 {
    match (view.pad, button) {
        (Some(look), Some(button)) => crate::pad::width(button, look, GLYPH),
        _ => (measure(key, CAP) + 10.0).max(GLYPH),
    }
}

/// The hints, from the lower right corner to the left.
pub(super) fn hints(view: &SettingsView) -> Vec<(&Hint, Rect)> {
    let foot = Places::of(view.size).foot;
    let mut right = foot.right();
    let mut all = Vec::new();
    for hint in view.hints.iter().rev() {
        let width = measure(&caps(&hint.action), HINT) + GLYPH_GAP + glyph_width(view, &hint.key, hint.button);
        all.push((hint, Rect::new(right - width, foot.y, width, foot.height)));
        right -= width + 12.0;
    }
    all
}

pub(super) fn target(view: &SettingsView, at: Point) -> Option<Target> {
    let places = Places::of(view.size);
    if places.tabs.contains(at) {
        return tabs(view).find(|(_, rect)| rect.contains(at)).map(|(i, _)| Target::Tab(i));
    }
    if places.foot.contains(at) {
        return hints(view).into_iter().find(|(hint, rect)| hint.on && rect.contains(at)).and_then(|(hint, _)| hint.does);
    }
    if !places.list.contains(at) && !places.track.contains(at) {
        return None;
    }
    let list = List::new(view);
    if places.track.contains(at) {
        return (list.most > 0.0).then(|| Target::Scrollbar(list.scroll_at(at)));
    }
    let (i, row, _) = list.visible_rows().find(|(_, rect, _)| rect.contains(at))?;
    let Row::Setting(setting) = &view.rows[i] else { return None };
    let rect = control_rect(&setting.control, row.right(), row.center().y);
    if rect.contains(at) {
        match setting.control {
            Control::Stepper { index, count, .. } => {
                let [previous, next] = arrows(rect);
                if index > 0 && previous.contains(at) {
                    return Some(Target::Previous(i));
                }
                if index < count.saturating_sub(1) && next.contains(at) {
                    return Some(Target::Next(i));
                }
            }
            Control::Switch(_) => return Some(Target::Switch(i)),
            Control::Slider { .. } => return Some(Target::Slider(i, slider_fraction(rect, at.x))),
            Control::Key { .. } | Control::Pad { .. } | Control::Button(_) => return Some(Target::Press(i)),
            Control::Fixed(_) => {}
        }
    }
    Some(Target::Row(i))
}

pub(super) const TITLE_HEIGHT: f32 = 30.0;
pub(super) const LINE_HEIGHT: f32 = 26.0;

/// What is said of the selected setting.
pub(super) struct About {
    pub title: Vec<String>,
    /// The line under the title.
    pub rule: f32,
    pub notice: Vec<String>,
    pub about: Vec<String>,
    pub notice_y: f32,
    pub about_y: f32,
    pub facts_y: f32,
    pub fact_count: usize,
}

impl About {
    pub fn new(view: &SettingsView) -> Self {
        const GAP: f32 = 12.0;
        let Info { title, notice, about, facts, .. } = &view.info;
        let room = Places::of(view.size).info;
        let title = wrap(&caps(title), TITLE, room.width, 2);
        let rule = room.y + title.len() as f32 * TITLE_HEIGHT + 6.0;
        let notice_y = rule + 16.0;
        // Reserve space for the facts before wrapping the description.
        let available = room.bottom() - notice_y;
        let fact_count = facts.len().min(((available - GAP - LINE_HEIGHT).max(0.0) / LINE_HEIGHT) as usize);
        let lines = ((available - GAP - fact_count as f32 * LINE_HEIGHT) / LINE_HEIGHT).max(0.0) as usize;
        let notice = wrap(notice.as_deref().unwrap_or_default(), BODY, room.width, lines);
        let (about_y, about) = if notice.is_empty() {
            (notice_y, wrap(about, BODY, room.width, lines))
        } else {
            // The notice matters more. Keep the description only where all of it fits.
            let end = notice_y + notice.len() as f32 * LINE_HEIGHT;
            let lines = ((available - GAP - fact_count as f32 * LINE_HEIGHT - (end - notice_y) - GAP) / LINE_HEIGHT).max(0.0) as usize;
            let whole = wrap(about, BODY, room.width, lines + 1);
            if whole.is_empty() || whole.len() > lines { (end, Vec::new()) } else { (end + GAP, whole) }
        };
        let facts_y = about_y + about.len() as f32 * LINE_HEIGHT + GAP;
        Self { title, rule, notice, about, notice_y, about_y, facts_y, fact_count }
    }
}

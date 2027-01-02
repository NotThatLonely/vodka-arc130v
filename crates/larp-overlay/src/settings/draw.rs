use super::layout::*;
use super::look::{self, slope, DANGER, DARK, INK, MUTED, PINK, WARN, WARN_ON_WHITE, WHITE};
use super::{Control, PadLook, Row, Setting, SettingsView, Target};
use crate::canvas::SLANT;
use crate::text::{baseline, fit, measure, Face, TextStyle};
use crate::{widgets, Canvas, Picture, Point, Rect, Rgb, Theme, Vram};

pub(super) fn panel(view: &SettingsView, theme: &Theme, scale: f32) -> Picture {
    let places = Places::of(view.size);
    let under = look::background(view.size, scale);
    let mut canvas = Canvas::on((*under).clone(), scale);
    let c = &mut canvas;
    widgets::logo(c, theme, Point::new(places.logo.x, places.logo.y), places.logo.width);
    name(c, view, theme, places.logo);
    tab_row(c, view, places.tabs);
    runs(c, view, places.runs);
    list(c, view, places.list, &under);
    if view.info != Default::default() {
        about(c, view, places.info);
    }
    count(c, view, places.count);
    foot(c, view);
    canvas.finish(0.0)
}

fn text(c: &mut Canvas, x: f32, y: f32, s: &str, style: TextStyle, colour: Rgb) -> f32 {
    c.text(Point::new(x, baseline(y, style)), s, style, colour)
}

/// ... that ends at `right`; where it begins.
fn text_to(c: &mut Canvas, right: f32, y: f32, s: &str, style: TextStyle, colour: Rgb) -> f32 {
    let x = right - measure(s, style);
    text(c, x, y, s, style, colour);
    x
}

fn centred(c: &mut Canvas, rect: Rect, s: &str, style: TextStyle, colour: Rgb) {
    let s = fit(s, style, rect.width + 0.001);
    text(c, rect.center().x - measure(&s, style) / 2.0, rect.center().y, &s, style, colour);
}

/// With a dark line around it, for what lies over the palms.
fn outlined(c: &mut Canvas, x: f32, y: f32, s: &str, style: TextStyle, colour: Rgb) -> f32 {
    for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0), (-0.7, -0.7), (0.7, -0.7), (-0.7, 0.7), (0.7, 0.7)] {
        text(c, x + dx, y + dy, s, style, DARK);
    }
    text(c, x, y, s, style, colour)
}

/// A leaning tab, `fill` and its edge as much of `colour` as said.
fn leaning(c: &mut Canvas, rect: Rect, colour: Rgb, fill: f32, edge: f32) {
    let middle = rect.center().y;
    let wide = 1.0 / c.scale();
    let reach = SLANT * rect.height / 2.0;
    let all = Rect { x: rect.x - reach, width: rect.width + 2.0 * reach, ..rect };
    c.shade(all, |p| {
        let shift = (middle - p.y) * SLANT * 0.8;
        let inside = (p.x - rect.x - shift).min(rect.right() + shift - p.x);
        let cover = (inside / wide + 0.5).clamp(0.0, 1.0);
        let at_edge = inside < 1.0 || p.y - rect.y < 1.0 || rect.bottom() - p.y < 1.0;
        (colour, cover * if at_edge { edge } else { fill })
    });
}

fn tab_row(c: &mut Canvas, view: &SettingsView, room: Rect) {
    let mut end = room.x;
    for (i, rect) in tabs(view) {
        let hover = view.hover == Some(Target::Tab(i));
        let ink = if i == view.tab {
            leaning(c, rect, WHITE, 1.0, 1.0);
            DARK
        } else {
            leaning(c, rect, Rgb::hex(0xffffff), if hover { 0.24 } else { 0.095 }, 0.28);
            WHITE
        };
        centred(c, rect, &caps(&view.tabs[i]), TAB, ink);
        end = rect.right();
    }
    if view.tabs.len() > 1 {
        let y = room.center().y;
        for (x, (key, button)) in [room.x, end + AT_TABS].into_iter().zip(TURNS) {
            glyph(c, view, x, y, key, button, true);
        }
    }
}

/// The picture of a button of the pad in hand, or else of a key; its width.
fn glyph(c: &mut Canvas, view: &SettingsView, x: f32, y: f32, key: &str, button: Option<u8>, on: bool) -> f32 {
    let width = glyph_width(view, key, button);
    let (word, round) = match (view.pad, button) {
        (Some(look @ PadLook::PlayStation), Some(button)) => return crate::pad::draw(c, x, y, GLYPH, button, look),
        (Some(look), Some(button)) => (crate::pad::word(button, look), button < 4),
        _ => (key, false),
    };
    let rect = if round { Rect::new(x, y - width / 2.0, width, width) } else { Rect::new(x, y - 8.0, width, 16.0) };
    let radius = if round { width / 2.0 } else { 4.5 };
    c.rounded(rect, radius, DARK);
    c.rounded(rect.inset(1.3), radius - 1.3, if on { WHITE } else { Rgb::hex(0x77687c) });
    centred(c, rect, word, CAP, DARK);
    width
}

fn runs(c: &mut Canvas, view: &SettingsView, room: Rect) {
    let mut width = room.width;
    let middle = room.y + 15.0;
    if let Some(fps) = view.fps.filter(|v| v.is_finite() && *v >= 0.0) {
        let number = TextStyle::new(Face::Narrow, 36.0);
        let unit = text_to(c, room.right(), middle + 4.5, "FPS", HINT, MUTED);
        let x = text_to(c, unit - 6.0, middle, &format!("{fps:.0}"), number, WHITE);
        width = x - room.x - 16.0;
    }
    if let Some(limit) = &view.limiter {
        let mut detail = String::new();
        for s in [&limit.figure, &limit.tip].into_iter().flatten().filter(|s| !s.is_empty()) {
            if !detail.is_empty() {
                detail.push(' ');
            }
            detail.push_str(s);
            if !s.ends_with(['.', '!', '?']) {
                detail.push('.');
            }
        }
        let colour = if limit.urgent { WARN } else { WHITE };
        text(c, room.x, middle, &fit(&caps(&limit.headline), TAB, width), TAB, colour);
        text(c, room.x, middle + 23.0, &fit(&detail, NOTE, room.width), NOTE, MUTED);
    }
    if let Some(memory) = &view.vram {
        vram(c, room, memory);
    }
}

fn vram_suffix(target: Option<u64>, budget: u64) -> String {
    let (limit, label) = match target {
        Some(n) if n > 0 => (n, "target"),
        _ if budget > 0 => (budget, "budget"),
        _ => return " GiB".into(),
    };
    format!(" / {:.1} GiB {label}", limit as f64 / 1_073_741_824.0)
}

#[test]
fn vram_label_distinguishes_target_from_budget() {
    let gib = 1u64 << 30;
    assert_eq!(vram_suffix(Some(12 * gib), 16 * gib), " / 12.0 GiB target");
    assert_eq!(vram_suffix(None, 16 * gib), " / 16.0 GiB budget");
    assert_eq!(vram_suffix(Some(0), 16 * gib), " / 16.0 GiB budget");
    assert_eq!(vram_suffix(Some(0), 0), " GiB");
}

fn vram(c: &mut Canvas, room: Rect, memory: &Vram) {
    let y = room.bottom() - 20.0;
    let limit = memory.target.filter(|&n| n > 0).unwrap_or(memory.budget);
    text(c, room.x, y, "VRAM", NOTE, MUTED);
    let says = format!("{:.1}{}", memory.used as f64 / 1_073_741_824.0, vram_suffix(memory.target, memory.budget));
    text_to(c, room.right(), y, &says, NOTE, if limit > 0 && memory.used > limit { WARN } else { INK });
    let bar = Rect::new(room.x, room.bottom() - 7.0, room.width, 7.0);
    let used = memory.used as f32 / memory.used.max(limit).max(1) as f32;
    meter(c, bar, used, false);
}

/// A bar as the game's sliders are: pink up to `fraction`, a dark line around it.
fn meter(c: &mut Canvas, rect: Rect, fraction: f32, on_white: bool) {
    let fill = rect.width * fraction.clamp(0.0, 1.0);
    c.shade(Rect { x: rect.x + fill, width: rect.width - fill, ..rect }, |_| (Rgb::hex(0xffffff), if on_white { 0.35 } else { 0.18 }));
    c.fill(Rect { width: fill, ..rect }, PINK);
    c.outline(rect, 0.0, 1.0, DARK);
}

fn list(c: &mut Canvas, view: &SettingsView, room: Rect, under: &Picture) {
    let list = List::new(view);
    c.clipped(room, |c| {
        for (i, rect, line) in list.visible_rows() {
            match &view.rows[i] {
                Row::Heading { title, .. } => {
                    text(c, rect.x, rect.y + line.title_middle, &fit(&caps(title), TITLE, rect.width), TITLE, WHITE);
                    let mut y = rect.y + line.note_top;
                    for note in &line.notes {
                        text(c, rect.x + INSET, y + NOTE_HEIGHT / 2.0 - 2.0, note, NOTE, MUTED);
                        y += NOTE_HEIGHT;
                    }
                }
                Row::Setting(setting) => row(c, view, i, rect, setting),
            }
        }
    });
    let [above, below] = FADES;
    if list.scroll > 0.0 {
        c.fade(Rect { height: above, ..room }, under, |y| 1.0 - (y - room.y) / above);
    }
    if list.scroll < list.most {
        let top = room.bottom() - below;
        c.fade(Rect { y: top, height: below, ..room }, under, |y| (y - top) / below);
    }
    if let Some(thumb) = list.thumb() {
        let hover = matches!(view.hover, Some(Target::Scrollbar(_)));
        c.shade(thumb, |_| (Rgb::hex(0xffffff), if hover { 0.45 } else { 0.2 }));
    }
}

/// The selected row: white, going over into the ground towards the lower right.
fn chosen(c: &mut Canvas, rect: Rect) {
    const WHITENESS: [(f32, f32); 6] = [(0.5, 1.0), (0.54, 0.9), (0.6, 0.8), (0.67, 0.7), (0.89, 0.365), (1.0, 0.25)];
    let middle = rect.center().y;
    c.shade(rect, |p| {
        let cover = slope(&WHITENESS, (p.x - rect.x + (p.y - middle) * 0.9) / rect.width);
        let edge = (p.y - rect.y).min(rect.bottom() - p.y).min(rect.right() - p.x) < 0.8;
        (WHITE, if edge { cover.max(0.45) } else { cover })
    });
}

fn row(c: &mut Canvas, view: &SettingsView, i: usize, rect: Rect, setting: &Setting) {
    let selected = view.selected == i;
    let (ink, soft) = if selected { (DARK, Rgb::hex(0x4a3a52)) } else { (INK, MUTED) };
    if selected {
        chosen(c, rect);
    } else if view.selected != i + 1 {
        let line = Rect::new(rect.x, rect.bottom() - 1.0, rect.width, 1.0);
        c.shade(line, |p| (Rgb::hex(0xffffff), slope(&[(0.5, 0.18), (0.97, 0.0)], (p.x - rect.x) / rect.width)));
    }
    let y = rect.center().y;
    let control = control_rect(&setting.control, rect.right(), y);
    let label = label(setting, rect.x + INSET, control);
    text(c, rect.x + INSET, y, &label.text, LABEL, ink);
    if let (Some(tag), Some(bounds)) = (&setting.tag, label.tag) {
        let ink = match (tag.warn, selected) {
            (true, true) => WARN_ON_WHITE,
            (true, false) => WARN,
            _ => soft,
        };
        c.outline(bounds, 3.0, 1.0, ink);
        centred(c, bounds.inset(4.0), &tag.text, TAG, ink);
    }
    if let Some(dot) = label.dot {
        c.circle(dot, DOT_RADIUS + 1.0, DARK);
        c.circle(dot, DOT_RADIUS, PINK);
    }

    let hover = view.hover;
    match &setting.control {
        Control::Stepper { value, index, count } => {
            let arrows = arrows(control);
            let lit = [hover == Some(Target::Previous(i)), hover == Some(Target::Next(i))];
            for (n, there) in [*index > 0, *index < count.saturating_sub(1)].into_iter().enumerate() {
                let (at, way) = (arrows[n].center(), if n == 0 { -1.0 } else { 1.0 });
                if there && lit[n] {
                    c.shade(arrows[n], |_| (Rgb::hex(0xffffff), 0.25));
                }
                let points = [(-2.0, -5.5), (3.0, 0.0), (-2.0, 5.5)].map(|(x, y)| Point::new(at.x + x * way, at.y + y));
                // (One that leads nowhere is still to be seen, as a place.)
                let ink = if there { ink } else if selected { Rgb::hex(0x9a86a0) } else { Rgb::hex(0x8a7090) };
                c.line(&points, 1.8, ink);
            }
            let x = arrows[0].x;
            // Beside a value that is a number its place would read as a part of it.
            let end = if value.ends_with(|c: char| c.is_ascii_digit()) {
                x - OF[0]
            } else {
                for (s, off, ink) in [(count.to_string(), OF[0], ink), ("/".into(), OF[1], soft), ((index + 1).to_string(), OF[2], ink)] {
                    text(c, x - off - measure(&s, VALUE) / 2.0, y, &s, VALUE, ink);
                }
                x - VALUE_END
            };
            let value = fit(value, VALUE, end - control.x);
            text_to(c, end, y, &value, VALUE, ink);
        }
        Control::Switch(on) => {
            let round = control.height / 2.0;
            c.rounded(control, round, DARK);
            let inside = control.inset(1.0);
            let lit = hover == Some(Target::Switch(i));
            let fill = match (on, lit) {
                (true, false) => PINK,
                (true, true) => PINK.mix(WHITE, 0.3),
                (false, false) => Rgb::hex(0x7b6382),
                (false, true) => Rgb::hex(0x957c9c),
            };
            c.rounded(inside, round - 1.0, fill);
            let x = if *on { control.right() - round } else { control.x + round };
            c.circle(Point::new(x, y), round - 2.5, DARK);
            c.circle(Point::new(x, y), round - 3.5, WHITE);
            text_to(c, control.x - WORD_GAP, y, if *on { "On" } else { "Off" }, VALUE, ink);
        }
        Control::Slider { value, fraction } => {
            meter(c, Rect { y: y - 4.5, height: 9.0, ..control }, *fraction, selected);
            let x = thumb_x(control, *fraction);
            let lit = matches!(hover, Some(Target::Slider(n, _)) if n == i);
            let thumb = Rect::new(x - 2.0, y - 7.0, 4.0, 14.0);
            c.fill(thumb, DARK);
            c.fill(thumb.inset(0.8), if lit { WHITE } else { PINK });
            centred(c, Rect::new(control.right() + 4.0, rect.y, READOUT, rect.height), value, VALUE, ink);
        }
        Control::Key { text, listening } => button(c, control, text, *listening, hover == Some(Target::Press(i)), ink),
        Control::Button(text) => button(c, control, text, false, hover == Some(Target::Press(i)), ink),
        Control::Pad { buttons, look, listening } => {
            let text = pad_text(buttons, *listening);
            button(c, control, text, *listening, hover == Some(Target::Press(i)), ink);
            if text.is_empty() {
                let wide = crate::pad::row_width(buttons, *look, PAD_ICON, PAD_GAP);
                let x = control.center().x - wide / 2.0;
                crate::pad::draw_row(c, x, control.center().y, PAD_ICON, PAD_GAP, buttons, *look);
            }
        }
        Control::Fixed(value) => {
            text_to(c, control.right(), y, &fit(value, VALUE, control.width), VALUE, soft);
        }
    }
}

/// What is pressed, as the tabs look.
fn button(c: &mut Canvas, rect: Rect, label: &str, listening: bool, hover: bool, ink: Rgb) {
    let ink = if listening {
        leaning(c, rect, PINK, 1.0, 1.0);
        DARK
    } else {
        leaning(c, rect, Rgb::hex(0xffffff), if hover { 0.3 } else { 0.12 }, 0.4);
        ink
    };
    centred(c, rect.inset(10.0), label, VALUE, ink);
}

fn about(c: &mut Canvas, view: &SettingsView, room: Rect) {
    let layout = About::new(view);
    let mut y = room.y + TITLE_MIDDLE;
    for title in &layout.title {
        text(c, room.x, y, title, TITLE, WHITE);
        y += TITLE_HEIGHT;
    }
    c.shade(Rect::new(room.x, layout.rule, room.width, 1.0), |p| {
        (PINK, slope(&[(0.5, 1.0), (1.0, 0.0)], (p.x - room.x) / room.width))
    });
    for (lines, top, colour) in [(&layout.notice, layout.notice_y, WARN), (&layout.about, layout.about_y, INK)] {
        for (i, line) in lines.iter().enumerate() {
            text(c, room.x, top + (i as f32 + 0.5) * LINE_HEIGHT, line, BODY, colour);
        }
    }
    let strong = TextStyle::new(Face::Bold, BODY.size);
    for (i, (label, value)) in view.info.facts.iter().take(layout.fact_count).enumerate() {
        let y = layout.facts_y + (i as f32 + 0.5) * LINE_HEIGHT;
        let x = room.x + text(c, room.x, y, &format!("{label}: "), strong, INK);
        text(c, x, y, &fit(value, BODY, room.right() - x), BODY, INK);
    }
}

/// "3 / 24", the selected setting's place among those of the page, and what just happened.
fn count(c: &mut Canvas, view: &SettingsView, room: Rect) {
    let settings = |rows: &[Row]| rows.iter().filter(|row| matches!(row, Row::Setting(_))).count();
    let all = settings(&view.rows);
    let y = room.center().y;
    let mut x = room.x + 1.0;
    if all > 0 {
        let here = settings(&view.rows[..view.rows.len().min(view.selected + 1)]);
        x += text(c, x, y, &here.to_string(), VALUE, WHITE) + 11.0;
        x += text(c, x, y, "/", VALUE, MUTED) + 11.0;
        x += text(c, x, y, &all.to_string(), VALUE, MUTED) + 26.0;
    }
    if let Some(status) = &view.status {
        let s = fit(&status.text, VALUE, (room.right() - x).max(0.0));
        text(c, x, y, &s, VALUE, if status.problem { DANGER } else { WHITE });
    }
}

/// Whose menu it is, beside the logo.
fn name(c: &mut Canvas, view: &SettingsView, theme: &Theme, logo: Rect) {
    let y = logo.center().y;
    let mut x = logo.right() + 10.0;
    x += text(c, x, y, "VODKA", TITLE, WHITE) + 7.0;
    x += text(c, x, y, "+ Arc 130V", TITLE, readable(theme.accent)) + 10.0;
    text(c, x, y + 3.0, &fit(&view.version, NOTE, 220.0), NOTE, MUTED);
}

fn foot(c: &mut Canvas, view: &SettingsView) {
    let room = Places::of(view.size).foot;
    let y = room.center().y;
    for (hint, rect) in hints(view) {
        if rect.x < room.x {
            break;
        }
        let lit = hint.does.is_some() && hint.does == view.hover;
        let ink = if !hint.on { Rgb::hex(0x77687c) } else if lit { PINK } else { WHITE };
        let width = outlined(c, rect.x, y, &caps(&hint.action), HINT, ink);
        glyph(c, view, rect.x + width + GLYPH_GAP, y, &hint.key, hint.button, hint.on);
    }
}

/// The launcher's colour, lighter where it would not be read on the dark corner.
fn readable(accent: Rgb) -> Rgb {
    let light = accent.0.iter().map(|&v| u32::from(v)).max().unwrap_or(0);
    if light < 0xa0 { WHITE } else { accent }
}

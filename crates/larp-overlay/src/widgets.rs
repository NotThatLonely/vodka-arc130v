//! The pieces the panels share, each drawn into a rectangle it is given.

use crate::canvas::{Canvas, Picture};
use crate::geometry::{Point, Rect, Size};
use crate::text::{self, Face, TextStyle};
use crate::theme::{Rgb, Theme};
use crate::{KeyHint, Vram};

const BORDER: f32 = 1.0;
const WHITE: Rgb = Rgb::hex(0xffffff);

fn centered(canvas: &mut Canvas, rect: Rect, label: &str, style: TextStyle, colour: Rgb) {
    // Allow for rounding when the view adds padding and we subtract it.
    let label = text::fit(label, style, rect.width + 0.001);
    let x = rect.center().x - text::measure(&label, style) / 2.0;
    let y = text::baseline(rect.center().y, style);
    canvas.text(Point::new(x, y), &label, style, colour);
}

const MARK: f32 = 72.0;
const G3_TEXT: TextStyle = TextStyle::new(Face::ItalicBlack, 22.0);

/// What is beside the mark on either side: room for "G3", whose letters lean out of their width.
fn beside() -> f32 {
    6.0 + text::measure("G3", G3_TEXT) + 4.0
}

pub fn mark_size() -> Size {
    Size::new(MARK + 2.0 * beside(), MARK)
}

/// The mark, exactly in the middle, with a small "G3" at its upper right corner and nothing behind it, for a dark screen.
pub fn mark(theme: &Theme, scale: f32) -> Picture {
    let mut canvas = Canvas::clear(mark_size(), scale);
    logo(&mut canvas, theme, Point::new(beside(), 0.0), MARK);
    let at = Point::new(beside() + MARK + 6.0, text::baseline(8.0, G3_TEXT));
    canvas.text(at, "G3", G3_TEXT, WHITE);
    canvas.finish(0.0)
}

/// The VODKA mark, a rounded square `size` wide.
pub fn logo(canvas: &mut Canvas, theme: &Theme, at: Point, size: f32) {
    // Keep the two closed paths in the original SVG's coordinates.
    enum Edge {
        Line(i16, i16),
        Quad(i16, i16, i16, i16),
    }
    use Edge::{Line, Quad};
    const SQUARE: &[Edge] = &[
        Line(588, 630), Quad(588, 545, 673, 545), Line(863, 545), Quad(948, 545, 948, 630),
        Line(948, 823), Quad(948, 908, 863, 908), Line(673, 908), Quad(588, 908, 588, 823),
    ];
    const GLYPH: &[Edge] = &[
        Line(622, 644), Quad(615, 621, 636, 621), Line(690, 621), Quad(708, 621, 715, 640),
        Line(766, 780), Line(825, 655), Quad(852, 585, 916, 612), Quad(929, 619, 922, 632),
        Quad(858, 618, 835, 671), Quad(882, 637, 907, 666), Quad(868, 655, 814, 716),
        Quad(865, 681, 893, 696), Quad(853, 696, 798, 766), Quad(830, 734, 875, 732),
        Line(818, 841), Quad(807, 861, 790, 861), Line(749, 861), Quad(721, 861, 708, 831),
    ];
    const STEPS: usize = 8;
    if !size.is_finite() || size <= 0.0 {
        return;
    }
    // viewBox="588 545 360 363", centred in a square viewport.
    let scale = size / 363.0;
    let point = |x, y| Point::new(at.x + (f32::from(x) - 586.5) * scale, at.y + (f32::from(y) - 545.0) * scale);
    let mut points = Vec::with_capacity(GLYPH.len() * STEPS);
    for (path, colour) in [(SQUARE, theme.accent), (GLYPH, theme.on_accent)] {
        points.clear();
        let mut start = at;
        for edge in path {
            match *edge {
                Line(x, y) => {
                    start = point(x, y);
                    points.push(start);
                }
                Quad(cx, cy, x, y) => {
                    let control = point(cx, cy);
                    let end = point(x, y);
                    for i in 1..=STEPS {
                        let t = i as f32 / STEPS as f32;
                        let u = 1.0 - t;
                        let quad = |a, b, c| u * u * a + 2.0 * u * t * b + t * t * c;
                        points.push(Point::new(quad(start.x, control.x, end.x), quad(start.y, control.y, end.y)));
                    }
                    start = end;
                }
            }
        }
        canvas.polygon(&points, colour);
    }
}

const CAP_STYLE: TextStyle = TextStyle::new(Face::SemiBold, 12.0);
const CAP_HEIGHT: f32 = 20.0;
const CAP_MIN: f32 = 22.0;
const CAP_PADDING: f32 = 6.0;
const CAP_RADIUS: f32 = 4.0;
const ARROW_LENGTH: f32 = 10.0;
const ARROW_HEAD: f32 = 2.2;
const ARROW_STROKE: f32 = 1.1;
const CAP_LABEL_MAX: f32 = 120.0;
const HINT_STYLE: TextStyle = TextStyle::new(Face::Regular, 14.0);
const HINT_GAP: f32 = 3.0;
const ACTION_MAX: f32 = 240.0;

fn arrow(key: &str) -> Option<Point> {
    match key {
        "Up" => Some(Point::new(0.0, -1.0)),
        "Down" => Some(Point::new(0.0, 1.0)),
        "Left" => Some(Point::new(-1.0, 0.0)),
        "Right" => Some(Point::new(1.0, 0.0)),
        _ => None,
    }
}

fn cap_width(key: &str) -> f32 {
    if let Some(d) = arrow(key) {
        if d.x == 0.0 { CAP_MIN } else { CAP_STYLE.size + CAP_PADDING * 2.0 }
    } else {
        (text::measure(key, CAP_STYLE).min(CAP_LABEL_MAX) + CAP_PADDING * 2.0).max(CAP_MIN)
    }
}

/// A key cap, its left and middle at `at`; its width.
pub fn key_cap(canvas: &mut Canvas, theme: &Theme, at: Point, key: &str) -> f32 {
    let rect = Rect::new(at.x, at.y - CAP_HEIGHT / 2.0, cap_width(key), CAP_HEIGHT);
    canvas.outline(rect, CAP_RADIUS, BORDER, theme.line_strong);
    if let Some(d) = arrow(key) {
        let c = rect.center();
        let p = |along: f32, across: f32| {
            Point::new(c.x + d.x * along - d.y * across, c.y + d.y * along + d.x * across)
        };
        let half = ARROW_LENGTH / 2.0;
        let tip = p(half, 0.0);
        let wing = |side| p(half - ARROW_HEAD, side);
        canvas.line(&[p(-half, 0.0), tip], ARROW_STROKE, theme.fg);
        canvas.line(&[wing(-ARROW_HEAD), tip, wing(ARROW_HEAD)], ARROW_STROKE, theme.fg);
    } else {
        centered(canvas, rect.inset(CAP_PADDING), key, CAP_STYLE, theme.fg);
    }
    rect.width
}

/// The caps of `hint` and what they do, from `at` (left, middle); the width.
pub fn key_hint(canvas: &mut Canvas, theme: &Theme, at: Point, hint: &KeyHint) -> f32 {
    let mut width = 0.0;
    for key in &hint.keys {
        width += key_cap(canvas, theme, Point::new(at.x + width, at.y), key) + HINT_GAP;
    }
    let action = text::fit(&hint.action, HINT_STYLE, ACTION_MAX);
    let baseline = Point::new(at.x + width, text::baseline(at.y, HINT_STYLE));
    width + canvas.text(baseline, &action, HINT_STYLE, theme.muted)
}

/// The width [`key_hint`] takes.
pub fn key_hint_width(hint: &KeyHint) -> f32 {
    let caps: f32 = hint.keys.iter().map(|key| cap_width(key) + HINT_GAP).sum();
    caps + text::measure(&text::fit(&hint.action, HINT_STYLE, ACTION_MAX), HINT_STYLE)
}

fn unit(fraction: f32) -> f32 {
    fraction.max(0.0).min(1.0)
}

const METER_RADIUS: f32 = 2.5;

/// A thin bar filled to `fraction`.
pub fn meter(canvas: &mut Canvas, theme: &Theme, rect: Rect, fraction: f32, accent: bool) {
    canvas.rounded(rect, METER_RADIUS, theme.line_strong);
    let filled = Rect { width: rect.width * unit(fraction), ..rect };
    canvas.rounded(filled, METER_RADIUS, if accent { theme.accent } else { theme.fg });
}

const SEGMENT_RADIUS: f32 = 3.0;
const SEGMENT_GAP: f32 = 1.0;
const MARK_WIDTH: f32 = 3.0;
const MARK_EXTRA: f32 = 3.0;
const MARK_GAP: f32 = 2.0;
const MARK_RADIUS: f32 = 2.0;

/// The card's memory: its pools as segments from bright to dim, and a mark
/// at the target.
pub fn vram_bar(canvas: &mut Canvas, theme: &Theme, rect: Rect, vram: &Vram) {
    if !(rect.width >= MARK_WIDTH && rect.height > 0.0) {
        return;
    }
    // The pools and the driver's figure can come from different samples.
    let total: u128 = vram.pools.iter().map(|pool| u128::from(pool.bytes)).sum();
    let scale = total.max(u128::from(vram.budget.max(vram.used))).max(1);
    let position = |bytes: u128| rect.x + rect.width * (bytes.min(scale) as f32 / scale as f32);
    let limit = vram.target.filter(|&n| n > 0).unwrap_or(vram.budget);
    let warning = limit > 0 && vram.used > limit;
    let mark = position(u128::from(limit)).min(rect.right() - MARK_WIDTH);

    // Leave the marker's ring unpainted so it matches the panel under the bar.
    let paint = |canvas: &mut Canvas, left: f32, right: f32, colour| {
        if right <= left {
            return;
        }
        let span = Rect::new(left, rect.y, right - left, rect.height);
        canvas.clipped(span, |canvas| canvas.rounded(rect, SEGMENT_RADIUS, colour));
    };
    let span = |canvas: &mut Canvas, left: f32, right: f32, colour| {
        if limit > 0 {
            paint(canvas, left, right.min(mark - MARK_GAP), colour);
            paint(canvas, left.max(mark + MARK_WIDTH + MARK_GAP), right, colour);
        } else {
            paint(canvas, left, right, colour);
        }
    };

    let mut bytes = 0;
    let mut x = rect.x;
    for (i, pool) in vram.pools.iter().enumerate() {
        bytes += u128::from(pool.bytes);
        let end = position(bytes);
        let colour = if warning { theme.warn } else { segment_colour(theme, i, vram.pools.len()) };
        span(canvas, x, end - SEGMENT_GAP, colour);
        span(canvas, x.max(end - SEGMENT_GAP), end, theme.bg);
        x = end;
    }
    // The driver may report usage even when no pool breakdown is available.
    let used = position(u128::from(vram.used));
    span(canvas, x, used, if warning { theme.warn } else { theme.fg });
    span(canvas, x.max(used), rect.right(), theme.line_strong);
    if limit > 0 {
        let marker = Rect::new(mark, rect.y - MARK_EXTRA, MARK_WIDTH, rect.height + 2.0 * MARK_EXTRA);
        canvas.rounded(marker, MARK_RADIUS, theme.accent);
    }
}

/// The colour of segment `index` of `count`, for a legend beside the bar.
pub fn segment_colour(theme: &Theme, index: usize, count: usize) -> Rgb {
    const SHADES: [f32; 6] = [1.0, 0.78, 0.60, 0.46, 0.35, 0.26];
    let i = index.min(count.saturating_sub(1)).min(SHADES.len() - 1);
    theme.bg.mix(theme.fg, SHADES[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pool;

    #[test]
    fn the_mark_stands_on_nothing_and_is_not_cut_off() {
        for scale in [0.7, 1.0, 1.67, 3.0] {
            let picture = mark(&Theme::parse(""), scale);
            let covers = |x: u32, y: u32| picture.alpha[(y * picture.width + x) as usize];
            let (w, h) = (picture.width, picture.height);
            assert!(covers(w / 2, h / 2) == 255 && picture.pixels.contains(&[255; 3]), "{scale}: the mark and white letters");
            assert!((0..h).all(|y| covers(w - 1, y) == 0) && (0..w).all(|x| covers(x, h - 1) == 0 || x.abs_diff(w / 2) <= h / 2), "{scale}: nothing cut off");
            // Of the row through its middle: the mark alone, as far from the left as from the right.
            let row: Vec<u32> = (0..w).filter(|&x| covers(x, h / 2) > 127).collect();
            assert!((row[0] + row[row.len() - 1]).abs_diff(w - 1) <= 1, "{scale}: in the middle");
        }
    }

    #[test]
    fn vram_fits_all_pools_even_when_the_sum_exceeds_the_counter_range() {
        let theme = Theme::EMBER;
        let mut canvas = Canvas::new(Size::new(120.0, 20.0), 1.0, theme.panel);
        let bar = Rect::new(10.0, 6.0, 100.0, 8.0);
        let pool = Pool { name: String::new(), bytes: u64::MAX };
        let vram = Vram { budget: u64::MAX, pools: vec![pool; 2], ..Vram::default() };
        vram_bar(&mut canvas, &theme, bar, &vram);
        let picture = canvas.finish(0.0);
        for row in picture.pixels.chunks_exact(120) {
            assert!(row[..10].iter().chain(&row[110..]).all(|&pixel| pixel == theme.panel.0));
        }
        let middle = &picture.pixels[10 * 120..];
        assert_eq!(middle[20], theme.fg.0);
        assert_eq!(middle[58], theme.panel.0);
        assert_eq!(middle[60], theme.accent.0);
        assert_eq!(middle[90], segment_colour(&theme, 1, 2).0);
    }

    #[test]
    fn over_target_usage_without_pools_keeps_the_marker_and_gap() {
        let theme = Theme::EMBER;
        let mut canvas = Canvas::new(Size::new(100.0, 16.0), 1.0, theme.bg);
        let vram = Vram { budget: 100, target: Some(50), used: 80, pools: vec![] };
        vram_bar(&mut canvas, &theme, Rect::new(0.0, 4.0, 100.0, 8.0), &vram);
        let picture = canvas.finish(0.0);
        let row = &picture.pixels[8 * 100..];
        assert_eq!(row[30], theme.warn.0);
        assert_eq!(row[49], theme.bg.0);
        assert_eq!(row[51], theme.accent.0);
        assert_eq!(row[54], theme.bg.0);
        assert_eq!(row[79], theme.warn.0);
        assert_eq!(row[80], theme.line_strong.0);
    }
}

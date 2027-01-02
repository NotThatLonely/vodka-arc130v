//! How the settings look: as the game's own settings page does, measured on a picture of it (1920 x 1200). The palms behind them are the
//! game's own ([`Art`]).

use crate::{Canvas, Picture, Rect, Rgb, Size};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

pub(super) const WHITE: Rgb = Rgb::hex(0xf9f9f9);
pub(super) const INK: Rgb = Rgb::hex(0xefe6f0);
pub(super) const MUTED: Rgb = Rgb::hex(0xc9b6cd);
/// Lines around controls, and what is written on white.
pub(super) const DARK: Rgb = Rgb::hex(0x20202c);
pub(super) const PINK: Rgb = Rgb::hex(0xfd8ab4);
pub(super) const WARN: Rgb = Rgb::hex(0xffd166);
pub(super) const WARN_ON_WHITE: Rgb = Rgb::hex(0x8a4b00);
pub(super) const DANGER: Rgb = Rgb::hex(0xff9a9a);
const PALM: Rgb = Rgb::hex(0x432b4f);

/// The picture behind the settings, from whoever has the game's files: how much each of its points covers, row after row. Without it there is the ground
/// alone.
pub struct Art {
    pub width: usize,
    pub covers: Vec<u8>,
}

static ART: OnceLock<Art> = OnceLock::new();

impl Art {
    /// Puts it behind the settings; the first one stays.
    pub fn show(self) {
        _ = ART.set(self);
    }

    /// At a place from 0 to 1 across and down, mixed from the four points around it.
    fn covers(&self, x: f32, y: f32) -> f32 {
        let size = [self.width, self.covers.len() / self.width.max(1)];
        if size.contains(&0) {
            return 0.0;
        }
        let [(left, right, across), (above, below, down)] = [(x, size[0]), (y, size[1])].map(|(at, n)| {
            let at = (at * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
            (at as usize, (at as usize + 1).min(n - 1), at.fract())
        });
        let row = |y: usize| {
            let point = |x: usize| f32::from(self.covers[y * self.width + x]);
            point(left) + (point(right) - point(left)) * across
        };
        (row(above) + (row(below) - row(above)) * down) / 255.0
    }
}

/// What lies between the stops of a slope, at `x`.
pub(super) fn slope(stops: &[(f32, f32)], x: f32) -> f32 {
    let after = stops.partition_point(|stop| stop.0 <= x);
    match (after.checked_sub(1).map(|i| stops[i]), stops.get(after)) {
        (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0),
        (Some(end), None) | (None, Some(&end)) => end.1,
        (None, None) => 0.0,
    }
}

/// The ground, from the dark corner at the lower left to the pink one at the upper right.
fn ground(x: f32, y: f32, grain: f32) -> Rgb {
    const STOPS: [u32; 12] =
        [0x432b4f, 0x482e53, 0x4c3156, 0x503359, 0x56365e, 0x5b3a63, 0x613d68, 0x6a416e, 0x734474, 0x7c487a, 0x854c7f, 0x8e5085];
    let at = (8.0 * (x - y) + 6.0).clamp(0.0, 11.3);
    let i = at as usize;
    let next = Rgb::hex(STOPS.get(i + 1).copied().unwrap_or(0x995489));
    let from = Rgb::hex(STOPS[i]);
    // Rounded up or down by chance: in even steps the slope would show as stripes.
    Rgb(std::array::from_fn(|n| {
        let (a, b) = (f32::from(from.0[n]), f32::from(next.0[n]));
        (a + (b - a) * at.fract() + grain) as u8
    }))
}

/// The ground with its palms for a picture of `size`. The last one is kept: it only changes with the size.
pub(super) fn background(size: Size, scale: f32) -> Arc<Picture> {
    static KEPT: Mutex<Option<(Size, f32, Arc<Picture>)>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, _, picture)) = kept.as_ref().filter(|kept| (kept.0, kept.1) == (size, scale)) {
        return picture.clone();
    }
    let picture = Arc::new(paint(Canvas::new(size, scale, PALM), size));
    *kept = Some((size, scale, picture.clone()));
    picture
}

fn paint(mut c: Canvas, size: Size) -> Picture {
    let scale = c.scale();
    c.shade(Rect::new(0.0, 0.0, size.width, size.height), |p| {
        // (Jimenez' interleaved gradient noise, 0 to 1.)
        let grain = (52.982_918 * (0.067_110_56 * (p.x * scale).floor() + 0.005_837_15 * (p.y * scale).floor()).fract()).fract();
        (ground(p.x / size.width, p.y / size.height, grain), 1.0)
    });
    if let Some(art) = ART.get() {
        // It is drawn for 16:9, covers the whole picture, and stands on its lower right corner.
        let wide = size.width.max(size.height * 16.0 / 9.0);
        let high = wide * 9.0 / 16.0;
        c.shade(Rect::new(0.0, 0.0, size.width, size.height), |p| (PALM, art.covers(1.0 - (size.width - p.x) / wide, 1.0 - (size.height - p.y) / high)));
    }
    c.finish(0.0)
}

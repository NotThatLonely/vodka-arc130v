//! What the player set (`docs/PC_SYSTEM.md`, "Settings"): `settings.ini` beside the saves, and what comes of it.
//!
//! An option is one of three kinds. Most are the engine's: fields of its own settings, for which the console's version has no menu. They go into
//! every block of settings the engine is about to make current ([`applying`]), so that already the first one has them. Some are ours, and who hears
//! of those stands in [`tell`]. The rest are options of the program that ran this game before: there is nothing for them here yet. They stay in the
//! file as they are, and the log names those that would change something.
//!
//! The file is the player's: a key is only ever replaced in its line, when the player changes it here. An environment variable that says the same
//! wins over it.
mod file;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use larp_core::patience::Patience;
use larp_game::hooks::SettingsManager;
use larp_game::settings::{BLOCK_SIZE, Kind, SETTINGS, ScreenEffect, Setting, TITLE_SIZES, Target, When, size, size_of, title_lists};

use crate::engine;
use crate::render::{neural, sharpen, warp};

/// An option, and what the player wants of it.
struct Opt {
    def: &'static Setting,
    /// Which of its choices stands in the file; none: as the engine has it, or we.
    pick: Option<usize>,
    /// What an environment variable says.
    env: Option<f64>,
    /// The engine's own value, as its first settings have it.
    own: Option<f64>,
    /// What was chosen when the game began.
    began: Option<usize>,
}

impl Opt {
    fn value(&self) -> Option<f64> {
        self.env.or_else(|| self.taken(self.pick).map(|i| self.def.choices[i].value))
    }

    /// The choice that counts: on a card of Intel's or NVIDIA's, one that there is not is as if nobody had chosen, and that is the maker's own.
    fn taken(&self, pick: Option<usize>) -> Option<usize> {
        pick.filter(|&i| there_is(self.def, self.def.choices[i].value) || !(crate::render::intel() || crate::render::nvidia()))
    }

    /// A value as the file would have it.
    fn text(&self, v: f64) -> String {
        match (self.def.choices.iter().find(|c| (c.value - v).abs() < 1e-4), self.def.target) {
            (Some(c), _) => c.text.into(),
            (None, Target::OutputSize { .. }) => {
                let (w, h) = size_of(v);
                format!("{w}x{h}")
            }
            _ => format!("{}", (v * 1000.0).round() / 1000.0),
        }
    }

    /// What it is if nobody says anything, if that is known.
    fn usual(&self) -> Option<f64> {
        match self.def.target {
            Target::Upscaler if crate::render::nvidia() => Some(DLSS),
            Target::Upscaler if crate::render::intel() => Some(XESS),
            Target::Upscaler | Target::Reflex => Some(0.0),
            Target::UpscalerScale => Some(SCALE),
            Target::FrameGenerator => Some(if crate::render::nvidia() { DLSS } else { XESS }),
            Target::TextureSharpness if crate::render::intel() => Some(1.0),
            target => target.layer_default().and_then(|text| choice(self.def, text)?).map(|i| self.def.choices[i].value).or(self.own),
        }
    }
}

/// Those among the upscalers and the frame generators that are here, and how much of the width and height the engine draws for them if nobody says.
pub(crate) const DLSS: f64 = 1.0;
pub(crate) const XESS: f64 = 3.0;
const SCALE: f64 = 2.0 / 3.0;

struct State {
    path: PathBuf,
    /// Why nothing of what stands in the file counts.
    unread: Option<String>,
    opts: Vec<Opt>,
    /// The size of the pictures the engine makes, once its first settings are current.
    output: Option<(u32, u32)>,
    /// What of the engine's own the player changed, and the engine has not heard of.
    changed: Vec<&'static str>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- The file and the environment ---------------------------------------------------------------------------------------------------------

/// The choice of `of` with this text, or with this number; `Some(None)`: `default`; none: it has no such choice.
fn choice(of: &Setting, text: &str) -> Option<Option<usize>> {
    if text.eq_ignore_ascii_case("default") {
        return Some(None);
    }
    let by_text = of.choices.iter().position(|c| c.text.eq_ignore_ascii_case(text));
    let by_number = || text.parse::<f64>().ok().and_then(|n| of.choices.iter().position(|c| (c.value - n).abs() < 1e-4));
    by_text.or_else(by_number).map(Some)
}

/// A part of the whole: "75%", "0.75".
fn part(text: &str, from: f64, to: f64) -> Option<f64> {
    let part = match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f64>().ok()? / 100.0,
        None => text.parse().ok()?,
    };
    (from..=to).contains(&part).then_some(part)
}

/// What the text of an option's environment variable means.
fn meant(of: &Setting, text: &str) -> Option<f64> {
    let text = text.trim();
    let word = text.to_ascii_lowercase();
    match of.target {
        // (Any rate, not only those of the menus.)
        Target::Field { .. } => text.parse::<u32>().ok().filter(|n| (1..=1000).contains(n)).map(f64::from),
        Target::DrawScale => part(text, 0.2, 1.5),
        Target::CrowdDensity | Target::TrafficDensity => part(text, 0.0, 1.5),
        Target::DisplayMode => match word.as_str() {
            "windowed" | "window" | "0" => Some(0.0),
            "borderless" | "borderless-fullscreen" | "borderless_fullscreen" | "fullscreen" | "exclusive" | "1" => Some(1.0),
            _ => None,
        },
        Target::PerfOverlay => match word.as_str() {
            "0" | "off" | "false" | "no" => Some(0.0),
            "minimal" => Some(1.0),
            "mini" | "small" | "simple" => Some(2.0),
            "1" | "on" | "true" | "yes" | "full" | "2" => Some(3.0),
            _ => None,
        },
        // (It was a switch once: 1 stands for all of it and 0 for nothing, not for the numbers of its choices.)
        Target::TextureSharpness if matches!(word.as_str(), "1" | "on" | "true" | "yes") => Some(0.0),
        Target::TextureSharpness if matches!(word.as_str(), "0" | "false" | "no") => Some(2.0),
        Target::PanelScale => part(text, 0.75, 2.0),
        Target::MenuScale => part(text, 0.75, 1.15),
        Target::OverlayOpacity => part(text, 0.4, 1.0),
        _ => match (choice(of, text).flatten(), word.as_str()) {
            (Some(i), _) => Some(of.choices[i].value),
            (None, "off" | "false" | "no") => Some(0.0),
            (None, "on" | "true" | "yes") => Some(1.0),
            _ => None,
        },
    }
}

fn environment(of: &Setting) -> Option<f64> {
    let name = of.env?;
    let text = std::env::var(name).ok().filter(|text| !text.trim().is_empty())?;
    let value = meant(of, &text);
    if value.is_none() {
        tracing::warn!("settings: {name}={text} is nothing {} can be; the file counts", of.key);
    }
    value
}

/// The options as `file` has them. Of a key that stands there twice the last value counts that is one.
fn options(path: &Path, file: &file::File) -> Vec<Opt> {
    let mut opts: Vec<_> = SETTINGS.iter().map(|def| Opt { def, pick: None, env: environment(def), own: None, began: None }).collect();
    for line in file.strays() {
        tracing::warn!("settings: {} line {line}: no `key = value`", path.display());
    }
    for e in file.entries() {
        let at = format!("{} line {}", path.display(), e.line);
        let Some(o) = opts.iter_mut().find(|o| o.def.key == e.key) else {
            tracing::warn!("settings: {at}: nobody knows `{}`", e.key);
            continue;
        };
        match choice(o.def, e.value) {
            Some(pick) => o.pick = pick,
            None => tracing::warn!("settings: {at}: {} is one of {}, not `{}`", e.key, file::values(o.def), e.value),
        }
    }
    opts.iter_mut().for_each(|o| o.began = o.pick);
    opts
}

/// How long somebody else may have the file for himself.
const PATIENCE: Duration = Duration::from_secs(3);

fn read(path: &Path) -> std::io::Result<Option<String>> {
    match Patience::of(PATIENCE).with(|| larp_core::text::read(path)) {
        Ok(text) if text.contains('\0') => Err(std::io::Error::other("it has bytes that are no text")),
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts `text` in the place of the file, which still has to say `before` (nothing: there is none). Either all of it is there afterwards or nothing
/// has changed.
fn write(path: &Path, before: Option<&str>, text: &str) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let new = path.with_extension(format!("ini.{}.{}.new", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let mut file = std::fs::File::create_new(&new)?;
    let done = (|| {
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        Patience::of(PATIENCE).with(|| {
            if read(path)?.as_deref() != before {
                return Err(std::io::Error::other("somebody else changed it meanwhile"));
            }
            std::fs::rename(&new, path)
        })
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done
}

/// Writes what is chosen for one option into the file. One after the other, and each what is chosen by then: of two changes in quick succession the last
/// one stands there.
fn keep_chosen(path: &Path, of: &'static Setting) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let pick = state().as_ref().and_then(|s| s.opts.iter().find(|o| o.def.key == of.key)?.pick);
    let kept = keep(path, of, pick.map_or("default", |i| of.choices[i].text));
    kept.map_err(|e| format!("it counts until the game ends; it is not kept: {e}"))
}

/// Writes a value for one option into the file, as it is by now.
fn keep(path: &Path, of: &Setting, value: &str) -> std::io::Result<()> {
    let before = read(path)?;
    let mut file = file::File::parse(&before.clone().unwrap_or_else(file::default_text));
    file.set(of.key, value, of.page);
    write(path, before.as_deref(), &file.text())
}

/// Reads the player's settings (a file with every option at its default is written if there is none) and tells everybody of ours. Once, before the
/// engine is changed.
pub fn load(path: PathBuf) {
    let mut unread = None;
    let text = match read(&path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            let text = file::default_text();
            if let Err(e) = write(&path, None, &text) {
                tracing::warn!("settings: {} is not written: {e}", path.display());
            }
            text
        }
        Err(e) => {
            tracing::warn!("settings: {} is not read, everything is as if nothing were set: {e}", path.display());
            unread = Some(format!("settings.ini was not read, and nothing in it counts until the next start: {e}"));
            String::new()
        }
    };
    let opts = options(&path, &file::File::parse(&text));
    let set = opts.iter().filter(|o| o.value().is_some());
    let (later, now): (Vec<_>, Vec<_>) = set.partition(|o| idle(o.def));
    let [now, later] = [now, later].map(|some| some.into_iter().filter_map(|o| Some((o.def.key, o.text(o.value()?)))).collect::<Vec<_>>());
    crate::session::settings(&path, &now, &later, opts.len());
    opts.iter().for_each(tell);
    *state() = Some(State { path, unread, opts, output: None, changed: Vec::new() });
}

/// What the player should know of the file.
pub(crate) fn trouble() -> Option<String> {
    state().as_ref()?.unread.clone()
}

// ---- What is ours -------------------------------------------------------------------------------------------------------------------------

/// Tells who has to know of an option that is not only a field of the engine's settings.
fn tell(o: &Opt) {
    let value = o.value();
    match o.def.target {
        // (The engine counts its time by the field; how long a frame really takes is the renderer's.)
        Target::Field { .. } if o.def.key == "frame_rate" => crate::render::frames::limit(value.map(|v| v.round() as u32)),
        Target::DisplayMode => crate::system::window::covers(value != Some(0.0)),
        Target::TextureDetail => engine::leave_out_levels(value.unwrap_or(0.0) as u32),
        Target::FirstPerson => engine::first_person::set(value == Some(1.0)),
        Target::FirstPersonFov => engine::view_angle::set(value.map(|v| v as f32).filter(|&v| v > 0.0)),
        Target::CrowdDensity => engine::crowds::set_people(value.map(|v| v as f32)),
        Target::TrafficDensity => engine::crowds::set_cars(value.map(|v| v as f32)),
        Target::ScreenEffect(effect) => engine::effects::keep(effect, value != Some(0.0)),
        Target::PerfOverlay => crate::panels::figures(value.unwrap_or(0.0) as u8),
        Target::FrameWarp => warp::ask(value == Some(1.0)),
        Target::FrameWarpReach => warp::ask_reach(value),
        Target::UpscalerScale => crate::render::hold::ask(drawn(value)),
        Target::Sharpening => sharpen::ask(value.or(o.usual()).unwrap_or(0.0)),
        Target::Sharpener => sharpen::ask_kind(value.unwrap_or(0.0) as u32),
        Target::NeuralRendering => neural::ask(|a| a.on = value == Some(1.0)),
        Target::NeuralRenderingScale => neural::ask(|a| a.scale = value.unwrap_or(1.0) as f32),
        Target::NeuralRenderingPasses => neural::ask(|a| a.passes = value.unwrap_or(1.0) as u32),
        Target::NeuralRenderingStyle => neural::ask(|a| a.style = value.unwrap_or(1.0) as u32),
        Target::NeuralRenderingStrength => neural::ask(|a| a.strength = value.unwrap_or(1.0) as f32),
        Target::NeuralRenderingDetail => neural::ask(|a| a.detail = value.unwrap_or(1.0) as f32),
        Target::NeuralRenderingLocalTone => neural::ask(|a| a.tone = value.unwrap_or(0.0) as f32),
        Target::NeuralRenderingSkinDetail => neural::ask(|a| a.skin = value.unwrap_or(-1.0) as f32),
        Target::NeuralRenderingAutoMask => neural::ask(|a| a.mask = value != Some(0.0)),
        Target::NeuralRenderingPreset => neural::ask(|a| a.preset = value.unwrap_or(0.0) as u32),
        _ => {}
    }
}

fn wanted(target: Target) -> Option<f64> {
    state().as_ref()?.opts.iter().find(|o| o.def.target == target)?.value()
}

/// Whether distant and hidden people, traffic and sound are updated less often, as it was at the start ([`engine::fast_simulation`]).
pub(crate) fn fast_simulation() -> bool {
    wanted(Target::FastSimulation) == Some(1.0)
}

/// How much of the engine's sharpness for upscaled materials is taken: 0 all of it, 1 one level less, 2 nothing.
/// Under XeSS, Intel's SDK recommends `log2(render/output)` (`1`, soft) rather than the title's `log2(render/output) - 1`
/// (`0`, sharp), which causes moving Moiré banding on fine fabric textures. Explicit user choices always win.
pub(crate) fn texture_sharpness() -> u32 {
    match wanted(Target::TextureSharpness) {
        Some(v) => v as u32,
        None if value("upscaler") == Some(XESS) => 1,
        None => 0,
    }
}

/// Whether surfaces seen at a slant are read with 16 samples, and not with as many as the engine says.
pub(crate) fn anisotropic_filtering() -> bool {
    wanted(Target::AnisotropicFiltering) != Some(0.0)
}

/// Whether one of the engine's effects of the screen stays.
pub fn screen_effect_kept(effect: ScreenEffect) -> bool {
    wanted(Target::ScreenEffect(effect)) != Some(0.0)
}

/// A size the engine's list does not have, if its code is changed for it.
static OTHER_SIZE: OnceLock<(u32, u32)> = OnceLock::new();

/// Changes the engine for the size asked for if that is not in its list (`larp-ultrawide`: VI-Ultrawide by outcome). Where that fails, the
/// largest that fits is taken, as [`listed`] says.
///
/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet; [`load`] was called, and [`install`] was not.
pub unsafe fn any_size(base: usize) {
    let given = state().as_ref().and_then(|s| s.opts.iter().find(|o| o.def.at_launch())?.value()).map(size_of);
    let Some((w, h)) = given.filter(|&(w, h)| !larp_game::settings::title_lists(w, h)) else { return };
    // SAFETY: by contract.
    match unsafe { larp_ultrawide::patch(base, (w, h)) } {
        Ok(changes) => {
            let _ = OTHER_SIZE.set((w, h));
            tracing::info!("settings: the engine takes {w}x{h}, which is not in its list ({changes} changes)");
        }
        Err(why) => tracing::warn!("settings: the engine does not take {w}x{h}: {why}"),
    }
}

/// The size of the picture if it is given: the engine has a list of them, and of another size the largest of those in it is taken.
pub fn output() -> Option<(u32, u32)> {
    let guard = state();
    let given = guard.as_ref()?.opts.iter().find(|o| o.def.at_launch())?.value()?;
    let (w, h) = size_of(given);
    Some(listed(w, h))
}

/// How much of the width and height is drawn, if the player says so; none: as much as holds the rate.
fn drawn(mode: Option<f64>) -> Option<f32> {
    Some(mode.unwrap_or(SCALE) as f32).filter(|&part| part != 0.0)
}

/// What is to make the picture as large as the screen ([`DLSS`], [`XESS`]), if not the engine itself: and how much of the width and height it draws.
pub(crate) fn upscaler() -> Option<(f64, f32)> {
    let chosen = value("upscaler").filter(|&v| v != 0.0)?;
    if ![DLSS, XESS].contains(&chosen) || chosen == DLSS && !crate::render::nvidia() {
        tracing::warn!("settings: this upscaler is not in this program, or not for this card; the game's own is taken");
        return None;
    }
    Some((chosen, drawn(wanted(Target::UpscalerScale)).unwrap_or(crate::render::hold::BEGINS)))
}

/// Who makes the pictures between the engine's: the one chosen when the game began.
fn generator(opts: &[Opt]) -> Option<f64> {
    let o = opts.iter().find(|o| o.def.target == Target::FrameGenerator)?;
    o.env.or_else(|| o.taken(o.began).map(|i| o.def.choices[i].value)).or_else(|| o.usual())
}

/// How many pictures are to be shown to each of the engine's, if `by` ([`DLSS`], [`XESS`]) is to make those between.
pub(crate) fn pictures_each(by: f64) -> Option<u32> {
    let ours = state().as_ref().and_then(|s| generator(&s.opts)) == Some(by);
    wanted(Target::FrameGeneration).filter(|&v| ours && v >= 1.0).map(|v| v as u32 + 1)
}

/// NVIDIA's Reflex: 0 off, 1 on, 2 with boost.
pub(crate) fn reflex() -> u32 {
    wanted(Target::Reflex).unwrap_or(0.0) as u32
}

/// NVIDIA's Ray Reconstruction makes the picture larger in DLSS's place.
pub(crate) fn ray_reconstruction() -> bool {
    wanted(Target::RayReconstruction) == Some(1.0)
}

/// Reflections go to Ray Reconstruction as they were traced. (Asked at the start.)
pub(crate) fn raw_reflections() -> bool {
    wanted(Target::RawReflections) == Some(1.0) && ray_reconstruction() && value("upscaler") == Some(DLSS) && crate::render::nvidia()
}

/// Reflections are traced for every point of the picture. (Asked at the start.)
pub(crate) fn full_reflections() -> bool {
    wanted(Target::FullReflections) == Some(1.0)
}

fn listed(w: u32, h: u32) -> (u32, u32) {
    if OTHER_SIZE.get() == Some(&(w, h)) {
        return (w, h);
    }
    let fits = TITLE_SIZES.iter().copied().filter(|&(lw, lh)| lw <= w && lh <= h);
    fits.max_by_key(|&(lw, lh)| u64::from(lw) * u64::from(lh)).unwrap_or((1280, 720))
}

/// The value an option has by now, if that is known.
pub(crate) fn value(key: &str) -> Option<f64> {
    let guard = state();
    let o = guard.as_ref()?.opts.iter().find(|o| o.def.key == key)?;
    o.value().or_else(|| o.usual())
}

/// An option as a menu shows it.
pub(crate) struct Shown {
    pub(crate) def: &'static Setting,
    /// What it is if nothing is chosen, if that is known.
    pub(crate) usual: Option<f64>,
    pub(crate) pick: Option<usize>,
    /// An environment variable says it: the value, and which.
    pub(crate) fixed: Option<(f64, &'static str)>,
    /// It counts from the next start on: what was chosen when the game began.
    pub(crate) next_start: Option<Option<usize>>,
}

/// All options that do something here, and the size of the picture.
pub(crate) fn shown() -> Vec<Shown> {
    let guard = state();
    let there = |o: &&Opt| !idle(o.def);
    // (XeSS's frame generation is switched while the game runs, DLSS's is not.)
    let live = guard.as_ref().is_some_and(|s| generator(&s.opts) == Some(XESS)) && crate::render::xefg::switches();
    let all = guard.iter().flat_map(|s| &s.opts).filter(there).map(|o| Shown {
        def: o.def,
        usual: o.usual(),
        pick: o.taken(o.pick),
        fixed: o.env.map(|v| (v, o.def.env.unwrap_or_default())),
        next_start: (at_start(o.def) && !(live && o.def.target == Target::FrameGeneration)).then_some(o.taken(o.began)),
    });
    all.collect()
}

#[cfg(test)]
pub(crate) fn on_the_menu() -> impl Iterator<Item = &'static Setting> {
    SETTINGS.iter().filter(|def| !idle(def))
}

/// Of the upscalers and the frame generators there are Intel's here, and NVIDIA's for its own cards.
pub(crate) fn there_is(of: &Setting, value: f64) -> bool {
    match of.target {
        Target::Upscaler if value == 0.0 => true,
        Target::Upscaler | Target::FrameGenerator => value == XESS || value == DLSS && crate::render::nvidia(),
        _ => true,
    }
}

/// It counts from the next start on.
fn at_start(of: &Setting) -> bool {
    use Target::*;
    matches!(of.when, When::Start(_)) || matches!(of.target, Upscaler | FrameGeneration | FrameGenerator | Reflex)
}

/// It does something on NVIDIA's cards only.
fn nvidias(of: &Setting) -> bool {
    use Target::*;
    [Reflex, RayReconstruction, RawReflections, FrameWarp, FrameWarpReach].contains(&of.target) || of.key.starts_with("neural_rendering")
}

/// The player's card has it.
#[cfg(test)]
pub(crate) fn of_this_card(key: &str) -> bool {
    crate::render::nvidia() || !SETTINGS.iter().any(|def| def.key == key && nvidias(def))
}

/// This program has nothing for it to change (yet).
fn idle(of: &Setting) -> bool {
    use Target::*;
    // (The engine makes all its pictures anew for `scaling_mode`, in the sizes they had: its own upscaler has the say, see `crate::scale`.)
    nvidias(of) && !crate::render::nvidia() || of.target == Hdr || ["sync_interval", "scaling_mode"].contains(&of.key)
}

/// The player chooses for an option: one of its choices, or none. It counts at once where that is possible; the file keeps it. An error says why it
/// does not, or that it only counts until the game ends.
pub(crate) fn choose(key: &str, pick: Option<usize>) -> Result<(), String> {
    let (path, def) = take(key, pick)?;
    keep_chosen(&path, def)
}

/// An option gets another value until the game ends, as the file would name it. (For scenes.)
pub(crate) fn try_out(key: &str, value: &str) -> Result<(), String> {
    take(key, named(key, value)?).map(|_| ())
}

/// The choice of an option that the file would name so (none: its default).
pub(crate) fn named(key: &str, value: &str) -> Result<Option<usize>, String> {
    let pick = SETTINGS.iter().find(|def| def.key == key).and_then(|def| choice(def, value));
    pick.ok_or_else(|| format!("no setting is {key} = {value}"))
}

/// The choice counts, as far as that is possible at once. The file, and the option it is.
fn take(key: &str, pick: Option<usize>) -> Result<(PathBuf, &'static Setting), String> {
    let mut guard = state();
    let s = guard.as_mut().ok_or("there are no settings")?;
    let o = s.opts.iter_mut().find(|o| o.def.key == key).ok_or("nobody knows it")?;
    if let Some(by) = o.def.env.filter(|_| o.env.is_some()) {
        return Err(format!("{by} in the environment says it"));
    }
    if pick.is_some_and(|i| i >= o.def.choices.len()) {
        return Err("it has no such choice".into());
    }
    o.pick = pick;
    let def = o.def;
    tracing::info!("settings: {key} = {}", pick.map_or("default", |i| def.choices[i].text));
    tell(o);
    if def.target.in_block() && !matches!(def.when, When::Start(_)) {
        s.changed.push(def.key);
        CHANGED.store(true, Release);
    }
    Ok((s.path.clone(), def))
}

/// The player looks through the eyes of the person played, or does not any more; the file keeps it.
pub fn change_first_person() {
    let on = !engine::first_person::on();
    engine::first_person::set(on);
    let path = state().as_mut().and_then(|s| {
        let o = s.opts.iter_mut().find(|o| o.def.target == Target::FirstPerson)?;
        o.pick = choice(o.def, if on { "on" } else { "off" }).flatten();
        Some((s.path.clone(), o.def))
    });
    let Some((path, def)) = path else { return };
    // (Whoever presses the key is the thread the game runs on, and a disk may take its time.)
    let written = move || match keep_chosen(&path, def) {
        Ok(()) => tracing::info!("settings: {} = {}", def.key, if on { "on" } else { "off" }),
        Err(why) => tracing::warn!("settings: {} = {}: {why}", def.key, if on { "on" } else { "off" }),
    };
    if let Err(e) = std::thread::Builder::new().name("pc-settings".into()).spawn(written) {
        tracing::warn!("settings: what was changed is not kept: {e}");
    }
}

// ---- The engine's own ---------------------------------------------------------------------------------------------------------------------

/// A block of the engine's settings.
#[derive(Clone, Copy)]
struct Block(*mut u8);

impl Block {
    /// # Safety
    /// It is a block of the engine's, which nobody else is at, and has a field of `kind` at `at`.
    unsafe fn get(self, at: usize, kind: Kind) -> f64 {
        // SAFETY: by contract.
        unsafe {
            let at = self.0.add(at);
            match kind {
                Kind::Bool => f64::from(at.read()),
                Kind::U32 => f64::from(at.cast::<u32>().read_unaligned()),
                Kind::I32 => f64::from(at.cast::<i32>().read_unaligned()),
                Kind::F32 => f64::from(at.cast::<f32>().read_unaligned()),
            }
        }
    }

    /// # Safety
    /// As for [`Self::get`].
    unsafe fn put(self, at: usize, kind: Kind, v: f64) {
        // SAFETY: by contract.
        unsafe {
            let at = self.0.add(at);
            match kind {
                Kind::Bool => at.write((v != 0.0).into()),
                Kind::U32 => at.cast::<u32>().write_unaligned(v as u32),
                Kind::I32 => at.cast::<i32>().write_unaligned(v as i32),
                Kind::F32 => at.cast::<f32>().write_unaligned(v as f32),
            }
        }
    }

    /// The value of an option; none: it is not one of the engine's.
    ///
    /// # Safety
    /// As for [`Self::get`]: the fields are those of the table.
    unsafe fn has(self, target: Target) -> Option<f64> {
        // SAFETY: by contract.
        unsafe {
            match target {
                Target::Field { at, kind } => Some(self.get(at, kind)),
                Target::OutputSize { width_at, height_at } => Some(size(self.get(width_at, Kind::U32) as u32, self.get(height_at, Kind::U32) as u32)),
                _ => None,
            }
        }
    }

    /// # Safety
    /// As for [`Self::has`].
    unsafe fn takes(self, target: Target, v: f64) {
        // SAFETY: by contract.
        unsafe {
            match target {
                Target::Field { at, kind } => self.put(at, kind, v),
                Target::OutputSize { width_at, height_at } => {
                    let (w, h) = size_of(v);
                    self.put(width_at, Kind::U32, w.into());
                    self.put(height_at, Kind::U32, h.into());
                }
                _ => {}
            }
        }
    }
}

/// What the option for how far things are drawn makes of the engine's own value of a field; none: it does not concern this one.
fn at_distance(key: &str, own: f64, scale: f64) -> Option<f64> {
    Some(match key {
        "lod_scale" if own > 0.0 => (own * scale).clamp(0.15, 4.0),
        "grass_lod" if own > 0.0 => (own * scale).clamp(0.1, 4.0),
        // (From which size on something is left out: it goes the other way, and only things closer than usual are.)
        "small_cull_threshold" if scale < 1.0 && own > 0.0 => (own / scale).min(4.0),
        "small_cull_threshold" if scale < 1.0 => ((1.0 - scale) * 2.5).clamp(0.0, 4.0),
        _ => return None,
    })
}

/// The engine is about to make these settings current: the player's go in. What there is to say, the first time.
///
/// # Safety
/// `block` is a block of the engine's settings, and nobody else is at it.
unsafe fn applying(s: &mut State, block: Block) -> Option<String> {
    let first = s.output.is_none();
    let scale = s.opts.iter().find(|o| o.def.target == Target::DrawScale).and_then(Opt::value);
    let mut ours = Vec::new();
    // SAFETY: by contract; the places of the fields are the table's.
    unsafe {
        for o in &mut s.opts {
            let Some(was) = block.has(o.def.target) else { continue };
            let own = *o.own.get_or_insert(was);
            let now = o.value().or_else(|| at_distance(o.def.key, own, scale?));
            if o.def.key == "lod_scale" {
                FARTHER.store(now.map_or(0, |v| (v as f32).to_bits()), Release);
            }
            if let Some(v) = now {
                block.takes(o.def.target, v);
                ours.push(format!("{} = {} (it had {})", o.def.key, o.text(v), o.text(was)));
            }
        }
        // The size of the picture is settled once: the engine makes its pictures once.
        if let Some(o) = s.opts.iter().find(|o| o.def.at_launch()) {
            let (w, h) = size_of(block.has(o.def.target).unwrap_or_default());
            let (w, h) = *s.output.get_or_insert(if title_lists(w, h) { (w, h) } else { listed(w, h) });
            block.takes(o.def.target, size(w, h));
            interface(block, (w, h), APART.get() == Some(&true));
            ours.push(format!("the picture is {w}x{h}"));
        }
    }
    first.then(|| ours.join(", "))
}

/// The engine can draw its interface into a picture of its own over the other one. It is to have one of 3840x2160 unless the picture is as large
/// itself, and nobody wants that one without the interface (`apart`): the memory for both is measured for that ([`engine::budget`]).
///
/// # Safety
/// As for [`applying`].
unsafe fn interface(block: Block, output: (u32, u32), apart: bool) {
    const OWN: usize = 0x638;
    const WIDTH: usize = 0x63C;
    const HEIGHT: usize = 0x640;
    // SAFETY: by contract; read in the engine's code.
    unsafe {
        if output == (3840, 2160) && !apart {
            block.put(OWN, Kind::Bool, 0.0);
        } else {
            block.put(OWN, Kind::Bool, 1.0);
            block.put(WIDTH, Kind::U32, 3840.0);
            block.put(HEIGHT, Kind::U32, 2160.0);
        }
    }
}

/// NVIDIA's DLSS frame generation, DLSS 5 and Frame Warp want the picture without the interface. As it was at the start: the engine makes its pictures once.
static APART: OnceLock<bool> = OnceLock::new();

fn apart() -> bool {
    let on = |target| wanted(target) == Some(1.0);
    *APART.get_or_init(|| crate::render::nvidia() && (pictures_each(DLSS).is_some() || on(Target::NeuralRendering) || on(Target::FrameWarp)))
}

static BASE: OnceLock<usize> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

extern "system" fn apply(manager: usize, block: *mut u8, flag: u32) -> u64 {
    let told = state().as_mut().map(|s| {
        let given = s.opts.iter().any(|o| o.def.at_launch() && o.value().is_some());
        // SAFETY: the engine's settings, which it is about to copy.
        let said = unsafe { applying(s, Block(block)) };
        (said, s.output.filter(|_| !given))
    });
    if let Some((Some(said), output)) = told {
        tracing::info!("settings: the engine's first ones: {said}");
        // (A size it kept itself is not known before.)
        if let (Some((w, h)), Some(&base)) = (output, BASE.get()) {
            // SAFETY: the program of this build, which makes its pictures after this.
            if let Err(why) = unsafe { engine::budget::fit(base, w, h, apart()) } {
                tracing::error!("{why}");
            }
        }
    }
    // SAFETY: the engine's function, with its own arguments.
    unsafe {
        let original: extern "system" fn(usize, *mut u8, u32) -> u64 = std::mem::transmute(ORIGINAL.load(Relaxed));
        original(manager, block, flag)
    }
}

/// Something waits for the engine to hear of it.
static CHANGED: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicUsize = AtomicUsize::new(0);
/// So much memory of the card's may be in pictures the engine gave up for the change before when it hears of the next: a change may have it make
/// all of them anew, and there is not room for many sets of them.
const GIVEN_UP: u64 = 512 << 20;
/// What the option for how far things are drawn changes ([`at_distance`]).
const BY_DISTANCE: [&str; 3] = ["lod_scale", "grass_lod", "small_cull_threshold"];

/// Puts what the player changed into a copy of the engine's settings. What it was, for the log.
///
/// # Safety
/// As for [`applying`].
unsafe fn changing(s: &mut State, block: Block) -> String {
    let changed = std::mem::take(&mut s.changed);
    let farther = changed.contains(&"draw_scale");
    let scale = s.opts.iter().find(|o| o.def.target == Target::DrawScale).and_then(Opt::value);
    let mut given = Vec::new();
    for o in &s.opts {
        let key = o.def.key;
        let Some(own) = o.own.filter(|_| changed.contains(&key) || (farther && BY_DISTANCE.contains(&key))) else { continue };
        let v = o.value().or_else(|| at_distance(key, own, scale?)).unwrap_or(own);
        // SAFETY: by contract.
        unsafe { block.takes(o.def.target, v) };
        given.push(format!("{key} = {}", o.text(v)));
    }
    given.join(", ")
}

/// The engine asks once a frame whether its settings want something done. What the player changed meanwhile goes to it then, the way its own menus
/// would change it: a copy of what is current with the new values in it, given to its function for that. It makes them current when it is time.
extern "system" fn asked(manager: usize) -> u64 {
    if CHANGED.load(Acquire)
        && crate::render::pictures_given_up() < GIVEN_UP
        && let Some(m) = engine::places().ok().and_then(|places| places.settings.as_ref())
    {
        // SAFETY: the engine's keeper of its settings, on the thread that looks after them.
        unsafe { hand_over(manager, m) };
    }
    // SAFETY: the engine's function, with its own argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(ASKED.load(Relaxed)) };
    original(manager)
}

/// # Safety
/// `manager` is the engine's keeper of its settings, as `m` has it, and nobody else is at it.
unsafe fn hand_over(manager: usize, m: &SettingsManager) {
    // SAFETY: by contract.
    let waits = [m.pending_flag_at, m.restart_flag_at].iter().any(|at| unsafe { ((manager + at) as *const u8).read() } != 0);
    if waits {
        // (It is still at the change before: with the next frame, then.)
        return;
    }
    let mut copy = vec![0u128; BLOCK_SIZE.div_ceil(16)];
    let block = copy.as_mut_ptr().cast::<u8>();
    let given = {
        let mut guard = state();
        let Some(s) = guard.as_mut() else { return };
        CHANGED.store(false, Relaxed);
        // SAFETY: as many bytes on both sides; the copy is ours alone.
        unsafe {
            std::ptr::copy_nonoverlapping((manager + m.current_at) as *const u8, block, BLOCK_SIZE);
            changing(s, Block(block))
        }
    };
    if given.is_empty() {
        return;
    }
    // SAFETY: the function in the keeper's own table; it copies the block.
    let took = unsafe {
        let table = (manager as *const usize).read();
        let take: extern "system" fn(usize, *const u8) -> u8 = std::mem::transmute(((table + m.set_slot) as *const usize).read());
        take(manager, block) & 1 != 0
    };
    tracing::info!("settings: the engine {}: {given}", if took { "changes" } else { "has already" });
}

/// The player's `lod_scale` as an `f32`'s bits, if there is one (0: none).
static FARTHER: AtomicU32 = AtomicU32::new(0);

/// The engine's function that sets the world's own scales.
static WORLD: AtomicUsize = AtomicUsize::new(0);

/// A world is loaded, and the engine sets how far its objects are drawn to 1, whatever is set. (As vodka's 95f17e2.)
extern "system" fn world() {
    // SAFETY: the engine's function, which has no arguments.
    let original: extern "system" fn() = unsafe { std::mem::transmute(WORLD.load(Acquire)) };
    original();
    let farther = f32::from_bits(FARTHER.load(Acquire));
    if farther > 0.0
        && let Some(base) = BASE.get()
        && let Some(m) = engine::places().ok().and_then(|places| places.settings.as_ref())
    {
        // SAFETY: the number the engine has set just now, on this thread.
        unsafe { ((base + m.world_lod) as *mut f32).write(farther) };
        tracing::info!("settings: a world is loaded; its objects are drawn at {farther} of the distance");
    }
}

/// Puts [`applying`] before the engine's own function that makes settings current, and [`asked`] before the one that says whether there are new ones.
///
/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet; [`load`] was called.
pub unsafe fn install(base: usize) -> Result<(), String> {
    let _ = BASE.set(base);
    apart();
    let manager = engine::places()?.settings.as_ref().ok_or("the engine: its settings are not in the table for this build")?;
    let f = &manager.apply;
    // SAFETY: by contract; the bytes are compared.
    unsafe {
        if let Some((w, h)) = output() {
            engine::budget::fit(base, w, h, apart())?;
        }
        let ours = [
            (f, apply as *const () as usize, &ORIGINAL),
            (&manager.needs_update, asked as *const () as usize, &ASKED),
            (&manager.world_lod_init, world as *const () as usize, &WORLD),
        ];
        for (f, ours, original) in ours {
            larp_loader::detour(base + f.rva, f.entry, f.rip_relative, ours, original).map_err(|e| format!("settings: the engine's at +{:#x}: {e}", f.rva))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use larp_game::settings::BLOCK_SIZE;

    use super::*;
    use std::os::windows::fs::OpenOptionsExt as _;

    fn opts(text: &str) -> Vec<Opt> {
        let mut all = options(Path::new("settings.ini"), &file::File::parse(text));
        // (Whoever runs the tests may have some of the variables.)
        all.iter_mut().for_each(|o| o.env = None);
        all
    }

    fn opt<'a>(all: &'a mut [Opt], key: &str) -> &'a mut Opt {
        all.iter_mut().find(|o| o.def.key == key).unwrap()
    }

    fn setting(key: &str) -> &'static Setting {
        SETTINGS.iter().find(|s| s.key == key).unwrap()
    }

    #[test]
    fn the_last_good_value_counts_and_the_environment_before_it() {
        let mut all = opts("[picture]\nframe_rate = 30\nframe_rate = 45\nframe_rate = 300\nvignette = OFF\nvignette = typo\nheat_haze = off\nheat_haze = default\nwho = 1\nstray\n");
        assert_eq!(opt(&mut all, "frame_rate").value(), Some(45.0));
        assert_eq!((opt(&mut all, "vignette").value(), opt(&mut all, "heat_haze").value()), (Some(0.0), None));
        let rate = opt(&mut all, "frame_rate");
        rate.env = Some(144.0);
        assert_eq!((rate.value(), rate.text(144.0), rate.text(40.0)), (Some(144.0), "144".into(), "40".into()));
    }

    #[test]
    fn a_variable_may_say_it_in_its_own_words() {
        let all = [
            ("frame_rate", "144", Some(144.0)),
            ("frame_rate", "0", None),
            ("frame_rate", "fast", None),
            ("traffic_density", "75%", Some(0.75)),
            ("traffic_density", "0.5", Some(0.5)),
            ("traffic_density", "9", None),
            ("display_mode", " Windowed ", Some(0.0)),
            ("display_mode", "fullscreen", Some(1.0)),
            ("resolution", "2560x1440", Some(size(2560, 1440))),
            ("resolution", "2560x1441", None),
            ("hdr", "true", Some(1.0)),
            ("upscaler", "off", Some(0.0)),
            ("first_person", "1", Some(1.0)),
            ("perf_overlay", "1", Some(3.0)),
            ("perf_overlay", "minimal", Some(1.0)),
            ("perf_overlay", "simple", Some(2.0)),
            ("panel_position", "Bottom-Left", Some(3.0)),
            ("overlay_opacity", "30%", None),
        ];
        for (key, text, want) in all {
            assert_eq!(meant(setting(key), text), want, "{key}={text}");
        }
    }

    #[test]
    fn the_log_names_what_cannot_be_done_yet() {
        let text = "reflex = on\nhdr = off\ndepth_of_field = off\nvignette = on\naim_vignette = off\nframe_generation = 2x\nframe_generator = dlss\nray_reconstruction = off\nframe_rate = 60\npanel_scale = 100%\n";
        let missing: Vec<_> = opts(text).iter().filter(|o| o.value().is_some() && idle(o.def)).map(|o| o.def.key).collect();
        let mut want = vec!["hdr"];
        want.extend(["reflex", "ray_reconstruction"].iter().filter(|_| !crate::render::nvidia()));
        want.sort_by_key(|k| SETTINGS.iter().position(|s| s.key == *k));
        assert_eq!(missing, want);
    }

    #[test]
    fn a_choice_changes_one_line_of_the_players_file() {
        let folder = std::env::temp_dir().join(format!("hustler-settings-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.ini");
        // None yet: all of it is written, and reads as nothing set.
        keep(&path, setting("first_person"), "on").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let set: Vec<_> = opts(&text).iter().filter(|o| o.value().is_some()).map(|o| o.def.key).collect();
        assert_eq!(set, ["first_person"]);
        // The player's own, with notes, other line ends and keys nobody here knows.
        let theirs = "; mine\r\n[picture]\r\nhdr = on ; for the TV\r\nsync_interval_of_mine = 1\r\nfirst_person = on\r\n";
        std::fs::write(&path, theirs).unwrap();
        keep(&path, setting("first_person"), "off").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Somebody else wrote it meanwhile: theirs stays.
        assert!(write(&path, Some("what it was"), "ours").is_err());
        assert!(write(&path, None, "ours").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Written with an editor that takes two bytes for a letter: read all the same, and written the usual way.
        let wide = |text: &str| [vec![0xFF, 0xFE], text.encode_utf16().flat_map(u16::to_le_bytes).collect()].concat();
        std::fs::write(&path, wide(theirs)).unwrap();
        keep(&path, setting("first_person"), "off").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Somebody has it for himself for a moment.
        let held = std::fs::File::options().read(true).share_mode(0).open(&path).unwrap();
        assert!(std::fs::read(&path).is_err());
        std::thread::scope(|s| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(held);
            });
            keep(&path, setting("first_person"), "on").unwrap();
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing is left over");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_engines_settings_get_the_players_and_keep_the_rest() {
        let mut block = vec![0u8; BLOCK_SIZE];
        let b = Block(block.as_mut_ptr());
        let field = |key: &str| match setting(key).target {
            Target::Field { at, kind } => (at, kind),
            _ => panic!("{key} is no field"),
        };
        let (rate, lod, grass, small) = (field("frame_rate"), field("lod_scale"), field("grass_lod"), field("small_cull_threshold"));
        let Target::OutputSize { width_at, height_at } = setting("resolution").target else { panic!() };
        // SAFETY: a block of this test's.
        unsafe {
            let fill = || {
                b.put(rate.0, rate.1, 30.0);
                b.put(lod.0, lod.1, 1.0);
                b.put(grass.0, grass.1, 0.5);
                b.put(small.0, small.1, 0.0);
                b.put(width_at, Kind::U32, 1920.0);
                b.put(height_at, Kind::U32, 1200.0);
                b.put(0x638, Kind::Bool, 0.0);
            };
            fill();
            let mut s = State { path: PathBuf::new(), unread: None, opts: opts("frame_rate = 60\ngrass_lod = default\n"), output: None, changed: Vec::new() };
            opt(&mut s.opts, "draw_scale").env = Some(0.5);
            let said = applying(&mut s, b).unwrap();
            assert!(said.contains("frame_rate = 60 (it had 30)") && said.contains("the picture is 1920x1080"), "{said}");
            let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-5, "{a} {b}");
            near(b.get(rate.0, rate.1), 60.0);
            near(b.get(lod.0, lod.1), 0.5);
            near(b.get(grass.0, grass.1), 0.25);
            near(b.get(small.0, small.1), 1.25);
            // The size the engine does not have became one it has, and the interface has its own picture.
            assert_eq!((b.get(width_at, Kind::U32), b.get(height_at, Kind::U32)), (1920.0, 1080.0));
            assert_eq!([0x638, 0x63C, 0x640].map(|at| b.get(at, if at == 0x638 { Kind::Bool } else { Kind::U32 })), [1.0, 3840.0, 2160.0]);
            // Again: the same comes out of it, and nothing is said.
            fill();
            assert_eq!(applying(&mut s, b), None);
            near(b.get(lod.0, lod.1), 0.5);
            assert_eq!(b.get(height_at, Kind::U32), 1080.0);
            // As large as the interface's picture: it needs none.
            let mut s = State { path: PathBuf::new(), unread: None, opts: opts(""), output: None, changed: Vec::new() };
            b.put(width_at, Kind::U32, 3840.0);
            b.put(height_at, Kind::U32, 2160.0);
            assert!(applying(&mut s, b).unwrap().ends_with("the picture is 3840x2160"));
            assert_eq!(b.get(0x638, Kind::Bool), 0.0);
        }
        assert_eq!([(2560, 1600), (3440, 1440), (1680, 1050), (800, 600)].map(|(w, h)| listed(w, h)), [(2560, 1440), (2560, 1440), (1664, 936), (1280, 720)]);
    }

    #[test]
    fn a_change_goes_into_a_copy_of_what_the_engine_has() {
        let at = |key: &str| match setting(key).target {
            Target::Field { at, kind } => (at, kind),
            _ => unreachable!(),
        };
        let mut bytes = vec![0u8; BLOCK_SIZE];
        let block = Block(bytes.as_mut_ptr());
        // SAFETY: this test's own.
        let get = |key: &str| unsafe { block.get(at(key).0, at(key).1) };
        let put = |key: &str, v| unsafe { block.put(at(key).0, at(key).1, v) };
        put("frame_rate", 30.0);
        put("lod_scale", 1.0);
        put("small_cull_threshold", 1.0);
        let mut s = State { path: PathBuf::new(), unread: None, opts: opts("frame_rate = 60\n"), output: Some((2560, 1440)), changed: Vec::new() };
        // SAFETY: as above.
        let turn = |s: &mut State| unsafe { changing(s, block) };
        // (What the engine had by itself is known from its first settings.)
        for o in &mut s.opts {
            // SAFETY: as above.
            o.own = unsafe { block.has(o.def.target) };
        }
        assert_eq!(turn(&mut s), "");
        let pick = |s: &mut State, key: &'static str, text: &str| {
            let o = s.opts.iter_mut().find(|o| o.def.key == key).unwrap();
            o.pick = choice(o.def, text).unwrap();
            s.changed.push(key);
        };
        pick(&mut s, "frame_rate", "default");
        assert_eq!((turn(&mut s).as_str(), get("frame_rate")), ("frame_rate = 30", 30.0));
        // How far things are drawn is three fields, except what the player has set by itself.
        pick(&mut s, "draw_scale", "50%");
        pick(&mut s, "small_cull_threshold", "4");
        turn(&mut s);
        assert_eq!((get("lod_scale"), get("small_cull_threshold"), get("grass_lod")), (0.5, 4.0, 0.0));
        pick(&mut s, "draw_scale", "default");
        pick(&mut s, "small_cull_threshold", "default");
        turn(&mut s);
        assert_eq!((get("lod_scale"), get("small_cull_threshold")), (1.0, 1.0));
        assert!(s.changed.is_empty());
    }

    #[test]
    fn a_menu_has_only_what_does_something() {
        let hidden: Vec<_> = SETTINGS.iter().filter(|d| idle(d)).map(|d| d.key).collect();
        assert!(["reflex", "ray_reconstruction", "raw_reflections", "frame_warp", "neural_rendering", "neural_rendering_preset"].iter().all(|key| hidden.contains(key) != crate::render::nvidia()));
        let nothing = ["hdr", "sync_interval"];
        assert!(nothing.iter().all(|key| hidden.contains(key)) && !hidden.contains(&"dark_edges"), "{hidden:?}");
        assert!(choose("no such thing", None).is_err());
        let later: Vec<_> = SETTINGS.iter().filter(|d| at_start(d) && !idle(d) && !["reflex", "raw_reflections"].contains(&d.key)).map(|d| d.key).collect();
        assert_eq!(later, ["resolution", "upscaler", "frame_generation", "frame_generator", "full_reflections", "texture_sharpness", "anisotropic_filtering", "aim_vignette", "fast_simulation", "reflection_quality"]);
    }

    #[test]
    fn who_makes_the_pictures_between_is_settled_at_the_start() {
        let mut all = opts("frame_generator = xess\n");
        let o = all.iter_mut().find(|o| o.def.key == "frame_generator").unwrap();
        o.pick = choice(o.def, "dlss").unwrap();
        assert_ne!(o.pick, o.began);
        assert_eq!(generator(&all), Some(XESS));
    }

    #[test]
    fn what_nobody_chose_has_a_value() {
        let all = opts("upscaler_mode = performance\n");
        let usual = |key: &str| all.iter().find(|o| o.def.key == key).unwrap().usual();
        let ours = ["upscaler", "upscaler_mode", "frame_generation", "frame_generator", "perf_overlay", "panel_position", "overlay_opacity", "vignette"];
        let [upscaler, generator] = if crate::render::nvidia() { [DLSS; 2] } else { [if crate::render::intel() { XESS } else { 0.0 }, XESS] };
        assert_eq!(ours.map(usual), [upscaler, 2.0 / 3.0, 0.0, generator, 0.0, 0.0, 0.8, 1.0].map(Some));
        assert_eq!(usual("gamma"), None, "the engine has not said it yet");
        let mode = all.iter().find(|o| o.def.key == "upscaler_mode").unwrap();
        assert!(mode.began.is_some() && mode.began == mode.pick);
    }

    #[test]
    fn on_a_card_of_a_maker_with_an_upscaler_what_is_not_here_is_that() {
        let (intel, nvidia) = (crate::render::intel(), crate::render::nvidia());
        for (other, there) in [("dlss", nvidia), ("fsr", false), ("xess", true)] {
            let mut all = opts(&format!("upscaler = {other}\nframe_generator = {other}\n"));
            for key in ["upscaler", "frame_generator"] {
                let o = opt(&mut all, key);
                assert_eq!(o.value().is_some(), there || !(intel || nvidia), "{key} = {other}");
                assert!(!(intel || nvidia) || o.usual() == Some(if nvidia { DLSS } else { XESS }));
            }
        }
        let mut all = opts("upscaler = off\n");
        assert_eq!(opt(&mut all, "upscaler").value(), Some(0.0), "the game's own can still be chosen");
    }
}

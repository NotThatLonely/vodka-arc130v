//! Puts the renderer together and in the engine's place (`docs/PC_RENDER.md`, "Switches").
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::*;

use super::ahead::{Drawn, Wanted};
use super::card;
use super::compiled::{self, Compiled};
use super::device::{self, Device, Parts};
use super::driver;
use super::engine::Engine;
use super::files::Files;
use super::frames;
use super::handles;
use super::hooks;
use super::met::Met;
use super::objects::Objects;
use super::pace::Pace;
use super::pack::Pack;
use super::pipelines::{Pipelines, kept_here};
use super::prepare;
use super::programs::Programs;
use super::recorder::Renderer;
use super::sampler_places;
use super::screen::{self, Asked, Screen};
use super::space::Space;
use super::submit::Submission;
use super::textures::Textures;
use super::views::{Views, Writer};
use super::xefg;
use crate::system::window;

/// The buffer of the tables' words: one for every persistent view, twice, and what draws of [`super::space`]'s frames in flight need besides.
const TABLES: u64 = 64 << 20;
/// Threads that make pipelines.
const PIPELINE_THREADS: usize = 8;
/// Threads that lay out textures which came whole with their resource.
const LOAD_THREADS: usize = 2;
/// How long a draw waits for its pipeline before it is left out. (The longest seen took the driver 8 s, beside five others. The frame waits for those too.)
const WAIT: Duration = Duration::from_secs(10);
/// How long for what the game can do without for a while. (From disk most take 4 ms; what the driver compiles anew takes up to 6.5 s, and the game stood
/// still for that.)
const BRIEF: Duration = Duration::from_millis(50);
/// A turn of the pipelines ([`Pipelines::turn`]).
const TURN: Duration = Duration::from_secs(1);

/// Where this renderer finds its things.
pub struct Places {
    /// The pack with the PC programs ([`super::pack`]). Beside it, with the ending `pipelines`, lies the list of the engine's pipelines.
    pub programs: PathBuf,
    /// The folder for what is kept of pipelines from run to run.
    pub pipelines: PathBuf,
}

/// The folder for what is kept of pipelines (`LARP_PC_RENDER_KEEP=0`: nothing is).
pub(super) fn folder(places: &Places) -> Option<PathBuf> {
    let kept = !std::env::var("LARP_PC_RENDER_KEEP").is_ok_and(|v| v.trim() == "0");
    let head = card::get().and_then(|card| compiled::card(&card.device).ok());
    kept.then(|| of_card(&places.pipelines, head))
}

/// The first card of a PC has the folder `pc`, and any other its own beside it. (What is kept of one is nothing to another, which would begin anew in
/// there: whoever plugs a card in now and then would wait an hour each time.)
fn of_card(all: &Path, head: Option<[u8; compiled::HEAD]>) -> PathBuf {
    let first = all.join("pc");
    let Some(head) = head else { return first };
    let [maker, model] = [8, 12].map(|at| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]));
    let own = all.join(format!("pc-{maker:04x}-{model:04x}"));
    let mut have = [0; 16];
    let anothers = std::fs::File::open(first.join(compiled::LIST)).and_then(|mut list| list.read_exact(&mut have)).is_ok() && have[8..] != head[8..16];
    if anothers || own.exists() { own } else { first }
}

/// The lists of the engine's pipelines: what it was seen to create anywhere, a file beside the pack; what else it created on this PC ([`met`]), also
/// with the renderer before this one. (A few are created only where the game needs them, so no single run knows them all.)
pub(super) fn known(places: &Places) -> Vec<PathBuf> {
    vec![places.programs.with_extension("pipelines"), prepare::own_list(places), places.pipelines.join("created-pipelines.bin")]
}

/// What the driver made of pipelines in earlier runs, and what those drew with. Without a folder, or if somebody else is at its files, the renderer
/// does without: all is compiled at its first use.
pub(super) fn kept(device: &ID3D12Device, queue: &ID3D12CommandQueue, folder: Option<&Path>) -> (Option<Compiled>, Option<Drawn>, Vec<Wanted>) {
    let Some(folder) = folder else { return (None, None, Vec::new()) };
    let say = |why: String| tracing::warn!(why, "PC renderer: pipelines are not kept");
    let compiled = compiled::card(device).and_then(|head| Compiled::open(folder, head));
    let compiled = compiled.and_then(|all| sampler_places::hold(device, queue, folder).map(|()| all)).map_err(say).ok();
    if compiled.is_some() {
        let off = driver::without_its_own(device);
        tracing::info!(off, "PC renderer: compiled pipelines are kept in {}; the driver's own cache", folder.display());
    }
    match Drawn::open(folder) {
        Ok((drawn, before)) => (compiled, Some(drawn), before),
        Err(why) => {
            say(why);
            (compiled, None, Vec::new())
        }
    }
}

/// Replaces the engine's graphics functions. On an error the title must not be started: it would draw with half of each.
///
/// # Safety
/// `base` is where the build all of this is for is mapped, for good, and none of its code has run. Behind [`super::card`].
pub unsafe fn install(base: usize, places: &Places) -> Result<(), String> {
    let card::Card { device, graphics, .. } = card::get().ok_or("PC renderer: there is no device")?;
    let device = device.clone();
    let folder = folder(places);
    prepare::before_play(&device, places);
    let (compiled, drawn, before) = kept(&device, graphics, folder.as_deref());
    let pack = Pack::open(&places.programs)?.in_waves_of_16(card::waves_of_16(&device)).in_pinned_waves(card::pinned_wave().is_some());
    let pack = Arc::new(pack.with_others(std::env::var_os("LARP_PC_RENDER_SWAP").map(Into::into)));
    let most = std::env::var("LARP_PC_RENDER_PIPELINES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or_else(kept_here);
    let pipelines = Pipelines::with(&device, pack.clone(), PIPELINE_THREADS, compiled)?.at_most(most);
    let space = Arc::new(Space::new(&device)?);
    let textures = Arc::new(Textures::new(&device)?);
    // (Twice as long where the words of every draw lie there too: they are most of it.)
    let tables = Arc::new(space.near(if card::stale_constants() { 2 * TABLES } else { TABLES })?);
    let files = Files::new(&device)?;
    let views = Views::new(&device, space.clone(), textures.clone(), tables, files.clone())?;
    // A draw waits for its pipeline. What is left out may never come again: the engine fills tables its lighting divides by once, while it
    // starts, and draws into atlases when something appears.
    let (wait, brief) = match std::env::var("LARP_PC_RENDER_WAIT").as_deref().map(str::trim) {
        Ok("0") => (Duration::ZERO, Duration::ZERO),
        Ok("all") => (WAIT, WAIT),
        _ => (WAIT, BRIEF),
    };
    let programs = Programs::new(pipelines, Box::new(device::described), wait).goes_on(brief).noted_in(drawn);
    super::clock::start(&device);
    {
        let space = space.clone();
        super::crash::ask(Box::new(move |va| space.what_is(va)));
    }
    let lists = Arc::new(Submission::new(&device, graphics.clone(), space.mapper().clone())?);
    let screen = Arc::new(Screen::new(&device, lists.queue(0).clone(), textures.clone(), Box::new(Asked), |_| window::handle(), crate::panels::over)?);
    // SAFETY: the caller's.
    let engine = unsafe { Engine::at(base) };
    let met = Arc::new(Met::new(pack));
    let made: &'static Device = Box::leak(Device::new(Parts {
        objects: Objects::new(lists.clone(), screen.clone(), base),
        writer: Writer::new(views.clone(), engine.views),
        files: files.clone(),
        hears: views.clone(),
        met: met.clone(),
        // SAFETY: as above.
        memory: unsafe { crate::system::allocator(base) },
        pace: Pace::new(frames::most, frames::begins),
    }));
    super::libraries::device_is(made.address());
    let r = Arc::new(Renderer::new(&device, engine, space, textures, views.clone(), programs, lists.clone())?);
    if super::card::for_intel("LARP_PC_RENDER_LISTS_AHEAD") {
        lists.make_ahead(|list| r.fill(list))?;
    }
    let thread = |name: String, f: Box<dyn FnOnce() + Send>| {
        std::thread::Builder::new().name(name).spawn(f).map(drop).map_err(|e| format!("PC renderer: a thread: {e}"))
    };
    {
        let f = files.clone();
        thread("pc-files".into(), Box::new(move || f.work()))?;
    }
    for i in 0..LOAD_THREADS {
        let f = files.clone();
        thread(format!("pc-loads-{i}"), Box::new(move || f.work_loads()))?;
    }
    // (The functions in place of its streaming name textures by handles, and write views of them without the device.)
    if !handles::answer(files, Writer::new(views, r.engine.views)) {
        return Err("PC renderer: it is there already".into());
    }
    if let Some(folder) = folder {
        let (known, r) = (known(places), r.clone());
        // (The engine may draw with many new ones in one frame, one after the other. Known now, they are compiled side by side.)
        thread("pc-met".into(), Box::new(move || met.work(&folder, &known, |of| drop(r.programs.pipelines.prepare(of, false)))))?;
    }
    {
        let l = lists.clone();
        thread("pc-landed".into(), Box::new(move || l.work()))?;
        let l = lists.clone();
        thread("pc-lists".into(), Box::new(move || l.make_ready()))?;
    }
    {
        let (r, mapper) = (r.clone(), r.space.mapper().clone());
        thread("pc-memory".into(), Box::new(move || r.space.work()))?;
        thread("pc-mapping".into(), Box::new(move || mapper.work()))?;
    }
    {
        let (r, lists) = (r.clone(), lists.clone());
        let mut tell = std::env::var("LARP_PC_RENDER_LEARN").is_ok_and(|v| v.trim() == "0").then(|| device.clone());
        let turns = move || {
            loop {
                std::thread::sleep(TURN);
                if let Some(Err(why)) = tell.as_ref().map(driver::learnt_nothing) {
                    tracing::warn!(why, "PC renderer: the driver goes on learning");
                    tell = None;
                }
                // SAFETY: a draw has a pipeline in its list, or is through with it, within microseconds; or the title stands still for good.
                unsafe { r.programs.turn(&|when| lists.through(when)) };
            }
        };
        thread("pc-pipelines".into(), Box::new(turns))?;
    }
    {
        let r = r.clone();
        let progress = move || r.programs.pipelines.progress();
        thread("pc-compiling".into(), Box::new(|| crate::panels::compiling::run(progress, xefg::begins, screen::blank, xefg::all_is_well)))?;
    }
    {
        let (r, own) = (r.clone(), prepare::own_list(places));
        let ahead = move || {
            r.programs.ahead(&before);
            match driver::wake(&device) {
                Ok(took) => tracing::info!("PC renderer: the driver's compiler is awake after {:.0} ms", took.as_secs_f64() * 1000.0),
                Err(why) => tracing::warn!(why, "PC renderer: the driver's compiler was not woken"),
            }
            let new = r.programs.keep(&own);
            if new > 0 {
                tracing::info!("PC renderer: {new} pipelines the last runs met are compiled and kept");
            }
        };
        thread("pc-ahead".into(), Box::new(ahead))?;
    }
    super::looks::start().map_err(|e| format!("PC renderer: a thread: {e}"))?;
    // SAFETY: as above, and no code of the title runs yet.
    unsafe { hooks::install(base, r, lists, screen, made) }.map_err(|e| format!("PC renderer: {e}"))?;
    tracing::info!("PC renderer: it is in the engine's place");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_card_keeps_its_pipelines_beside_the_first_ones() {
        let all = compiled::tests::folder("cards");
        let card = |maker: u8| {
            let mut head = [0; compiled::HEAD];
            (head[8], head[9], head[12]) = (maker, 0x10, 5);
            head
        };
        assert_eq!([None, Some(card(0xde))].map(|head| of_card(&all, head)), [all.join("pc"), all.join("pc")], "nothing is there yet");
        std::fs::create_dir_all(all.join("pc")).unwrap();
        std::fs::write(all.join("pc").join(compiled::LIST), card(0xde)).unwrap();
        assert_eq!(of_card(&all, Some(card(0xde))), all.join("pc"));
        let other = of_card(&all, Some(card(0x86)));
        assert_eq!(other, all.join("pc-1086-0005"));
        // (Its own stays its own, also if somebody deletes the first card's.)
        std::fs::create_dir_all(&other).unwrap();
        std::fs::remove_dir_all(all.join("pc")).unwrap();
        assert_eq!(of_card(&all, Some(card(0x86))), other);
        let _ = std::fs::remove_dir_all(&all);
    }
}

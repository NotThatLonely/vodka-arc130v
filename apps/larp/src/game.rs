//! What is made from the player's copy of the title, all of it in `<cache>/hustler`: `program/vodka-game.exe` with the engine's library and
//! Direct3D beside it, `render.pack`, and what the engine keeps itself.
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use hustler_pc::{system::program, title};
use larp_core::Config;
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use crate::{Console, job::Job};

pub const PROGRAM: &str = "vodka-game.exe";
/// Beside `vodka.exe`, and wanted beside the title's program.
const ENGINE: &str = "hustler_game.dll";
/// The engine in a release (`build.rs`). Empty in other builds: then the file beside `vodka.exe` is it.
static CARRIED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/engine.dll"));
const LIBRARIES: [&str; 2] = [ENGINE, r"D3D12\D3D12Core.dll"];
/// Raise it when `larp-shader` or `hustler-pack` makes something else of the same shaders.
const PACK: &str = "3";

pub struct Game {
    folder: PathBuf,
    /// Of `vodka.exe`.
    install: PathBuf,
    engine: PathBuf,
    paths: Config,
}

/// How many of the title's shaders are in the pack.
pub struct Pack {
    new: bool,
    console: usize,
    failed: usize,
}

impl Pack {
    /// The line the launcher reads.
    pub fn report(&self, pipelines: usize) {
        let good = self.console.saturating_sub(self.failed);
        let (kept, new) = if self.new { (0, good) } else { (good, 0) };
        println!("prepared     {good}/{} shaders ({kept} cached, {new} newly translated, {pipelines} pipelines, {} skipped)", self.console, self.failed);
    }
}

fn at<E: std::fmt::Display>(path: &Path) -> impl FnOnce(E) -> String + '_ {
    move |why| format!("{}: {why}", path.display())
}

impl Game {
    pub fn of(folder: &Path) -> Result<Game, String> {
        let folder = std::path::absolute(folder).map_err(at(folder))?;
        if !folder.join(title::PROGRAM).is_file() {
            return Err(format!("there is no {} in {}", title::PROGRAM, folder.display()));
        }
        let own = std::env::current_exe().map_err(|e| e.to_string())?;
        let paths = Config::load().map_err(|e| format!("{e:#}"))?;
        // (Outside a source tree, or this fails: the title's code is never written into one.)
        let engine = paths.cache_subdir("hustler").map_err(|e| format!("{e:#}"))?;
        Ok(Game { folder, install: own.parent().unwrap_or(&own).to_owned(), engine, paths })
    }

    /// The title's PC program, up to date.
    fn program(&self) -> Result<PathBuf, String> {
        let (from, folder) = (self.folder.join(title::PROGRAM), self.engine.join("program"));
        let original = std::fs::read(&from).map_err(at(&from))?;
        let hash = blake3::hash(&original);
        if hash.to_hex().as_str() != title::BUILD {
            return Err(format!("{} is not the build of the title this version supports (1.0.2.1)", from.display()));
        }
        let made = program::make(&original, *hash.as_bytes(), env!("CARGO_PKG_VERSION"), &program::windows_has)?;
        let program = folder.join(PROGRAM);
        put(&program, &made.bytes)?;
        for name in LIBRARIES {
            if name == ENGINE && !CARRIED.is_empty() {
                put(&folder.join(name), CARRIED)?;
                continue;
            }
            let from = self.install.join(name);
            put(&folder.join(name), &std::fs::read(&from).map_err(at(&from))?)?;
        }
        Ok(program)
    }

    fn pack_file(&self) -> PathBuf {
        self.engine.join("render.pack")
    }

    /// The pack of the title's shaders, made if it is not there or was made from something else.
    pub fn pack(&self) -> Result<Pack, String> {
        let hand = std::env::var_os("LARP_SHADER_REPLACE").filter(|v| !v.is_empty()).map_or_else(|| self.install.join("shader-replace"), PathBuf::from);
        let (pack, note) = (self.pack_file(), self.engine.join("render.pack.txt"));
        let plain = format!("{PACK} {} {}", title::BUILD, contents(&hand)?);
        // `LARP_PC_PIN_WAVE=16|32` (Xe2 test, `CONTINUE.md`): the pack also holds a form of every compute program in waves of that width. A pack
        // made so has all a plain one has, so a run without the variable keeps it; asked for, it is made again where it was made without.
        let pin = hustler_pack::pinned_wave();
        let of = pin.map_or_else(|| plain.clone(), |n| format!("{plain} pin{n}"));
        let kept = std::fs::read_to_string(&note).ok().and_then(|text| {
            let mut ways = vec![of.clone()];
            if pin.is_none() {
                ways.extend([16, 32].map(|n| format!("{plain} pin{n}")));
            }
            ways.iter().find_map(|way| noted(&text, way))
        });
        if pack.is_file()
            && let Some(kept) = kept
        {
            return Ok(kept);
        }
        // (The launcher knows this line and shows it in the player's language.)
        println!("containers   scanning for shaders");
        // What this PC's title was seen to create with the engine before this one: with it nearly all is compiled before play.
        let (list, seen) = (pack.with_extension("pipelines"), self.paths.cache_dir.join(r"pipelines\created-pipelines.bin"));
        if !list.exists() && seen.is_file() {
            std::fs::copy(&seen, &list).map_err(at(&seen))?;
        }
        let last = AtomicUsize::new(0);
        let far = |done: usize, of: usize| {
            let percent = done * 100 / of.max(1);
            if last.fetch_max(percent, Relaxed) < percent {
                println!("PROGRESS {done}/{of}");
            }
        };
        let made = hustler_pack::make(&self.folder, &pack, Some(&hand), include_str!(concat!(env!("OUT_DIR"), "/reads.txt")), &far)?;
        std::fs::write(&note, format!("{of}\n{} {}\n", made.console, made.failed)).map_err(at(&note))?;
        Ok(Pack { new: true, console: made.console, failed: made.failed })
    }

    fn command(&self, program: &Path, console: Console) -> Command {
        let mut command = Command::new(program);
        command.current_dir(&self.install).stdin(Stdio::null());
        command
            .env("LARP_GAME_DIR", &self.folder)
            .env("LARP_CACHE_DIR", &self.engine)
            .env("LARP_DATA_DIR", &self.paths.data_dir)
            .env("LARP_PC_RENDER_PACK", self.pack_file())
            // The panels over the picture say it.
            .env("LARP_VODKA_VERSION", env!("CARGO_PKG_VERSION"))
            .env("LARP_CONSOLE", match console {
                Console::SeriesX => "series-x",
                Console::SeriesS => "series-s",
            });
        // The engine looks for these beside its program, which is not where the player's are.
        for (name, folder) in [("LARP_XESS_PATH", "xess"), ("LARP_DLSS_PATH", "dlss"), ("LARP_STREAMLINE_DIR", "streamline"), ("LARP_MODS_DIR", "mods")] {
            if std::env::var_os(name).is_none_or(|v| v.is_empty()) {
                command.env(name, self.install.join(folder));
            }
        }
        command
    }

    /// Compiles what the title is known to create, for this card and driver. How many pipelines that are.
    pub fn compile(&self, console: Console) -> Result<usize, String> {
        let program = self.program()?;
        let job = Job::new()?;
        let mut all = 0;
        // (Intel's compiler ends its process now and then; what is done by then is kept, so another try goes on behind it.)
        for left in (0..5).rev() {
            let mut child = self.command(&program, console).env("LARP_PC_RENDER_COMPILE", "1").stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(at(&program))?;
            job.holds(&child)?;
            for line in BufReader::new(child.stderr.take().expect("it was asked for")).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                eprintln!("{}", line.trim_end());
                if let Some((done, of, listed)) = compiled(&line) {
                    all = listed;
                    if of > 0 {
                        println!("PROGRESS {done}/{of}");
                    }
                }
            }
            let ended = child.wait().map_err(|e| e.to_string())?;
            if ended.success() {
                return Ok(all);
            }
            if left == 0 {
                return Err(format!("the graphics driver's compiler ended again and again ({ended})"));
            }
            eprintln!("vodka: compiling ended with {ended}; it goes on where it was");
        }
        unreachable!("the last try returns")
    }

    /// Starts the title and waits for its end. Its exit code.
    pub fn play(&self, console: Console, stream_budget: Option<u64>, arguments: &[String]) -> Result<i32, String> {
        let program = self.program()?;
        let mut command = self.command(&program, console);
        command.args(arguments);
        if let Some(mb) = stream_budget {
            command.env("LARP_STREAM_BUDGET_MB", mb.to_string());
        }
        let job = Job::new()?;
        let mut child = command.spawn().map_err(at(&program))?;
        job.holds(&child)?;
        // SAFETY: a plain call. (The right to the front that whoever started us gave does not go on to the game by itself.)
        unsafe { AllowSetForegroundWindow(child.id()) };
        // (The launcher looks for the title's window and crash record by this.)
        println!("VODKA-GAME-PID {}", child.id());
        let ended = child.wait().map_err(|e| e.to_string())?;
        Ok(ended.code().unwrap_or(1))
    }
}

/// `bytes` in `path`, whole or not at all, and only written if something else is there.
fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() == bytes.len() as u64) && std::fs::read(path).is_ok_and(|there| there == bytes) {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().unwrap_or(path)).map_err(at(path))?;
    let new = path.with_extension("new");
    std::fs::write(&new, bytes).and_then(|()| std::fs::rename(&new, path)).map_err(at(path))
}

/// Names a folder's files and what is in them.
fn contents(folder: &Path) -> Result<String, String> {
    let files = std::fs::read_dir(folder).map_err(at(folder))?;
    let mut files: Vec<_> = files.flatten().map(|f| f.path()).filter(|p| p.is_file()).collect();
    files.sort();
    let mut all = blake3::Hasher::new();
    for file in files {
        all.update(file.file_name().unwrap_or_default().as_encoded_bytes());
        all.update(blake3::hash(&std::fs::read(&file).map_err(at(&file))?).as_bytes());
    }
    Ok(all.finalize().to_hex().to_string())
}

/// What [`Game::pack`] wrote down of a pack, if that was made `of` the same.
fn noted(text: &str, of: &str) -> Option<Pack> {
    let (first, counts) = text.split_once('\n')?;
    let (console, failed) = counts.trim().split_once(' ')?;
    (first == of).then_some(Pack { new: false, console: console.parse().ok()?, failed: failed.parse().ok()? })
}

/// Of the engine's line on how far compiling is: so many done, of so many that were missing, of so many in all.
fn compiled(line: &str) -> Option<(usize, usize, usize)> {
    let number = |text: &str| text.split_whitespace().next_back()?.parse().ok();
    let (done, rest) = line.split_once(" of ")?;
    let (of, rest) = rest.split_once(" compiled in ")?;
    let (_, rest) = rest.split_once(" threads), ")?;
    let listed = rest.split_once(" of ")?.1.split(' ').next()?;
    Some((number(done)?, of.parse().ok()?, listed.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engines_progress_is_understood() {
        let line = "2026-12-25T05:44:02Z  INFO hustler_pc::render::prepare: PC renderer: compiling before play: 44 of 1914 compiled in 0.2 minutes, 5 % \
                    of the work (51495 ms expected, 73327 on 12 threads), 98841 of 100755 were there, 0 cannot be; kept";
        assert_eq!(compiled(line), Some((44, 1914, 100755)));
        assert_eq!(compiled("PC renderer: 3 of 4 lists are read"), None);
    }

    #[test]
    fn a_pack_made_of_something_else_is_made_again() {
        let kept = noted("1 abc def\n100 3\n", "1 abc def").unwrap();
        assert_eq!((kept.new, kept.console, kept.failed), (false, 100, 3));
        assert!(noted("1 abc def\n100 3\n", "2 abc def").is_none());
        assert!(noted("1 abc def\n", "1 abc def").is_none());
    }
}

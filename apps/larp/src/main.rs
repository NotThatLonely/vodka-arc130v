//! `vodka.exe`: the way in to the engine (`engine/`, Hustler).
//!
//! The engine is not a program of its own: it is a library (`hustler_game.dll`) in which a PC version of the title's executable begins, and
//! that version is made here from the player's own copy, as is the pack of its shaders. Both hold the title's code, so they go into the cache
//! folder and nowhere else. `run` makes what is missing, starts that program and stands in for it: its output, its exit code, and its end
//! when this process is ended.

mod game;
mod job;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};

/// The build's identity (`build.rs` `build_id`), kept in the executable as
/// `VODKA-BUILD-ID:<id>;` for the release script to check and logged at start.
#[used]
static BUILD_ID: &str = concat!("VODKA-BUILD-ID:", env!("VODKA_BUILD_ID"), ";");

#[derive(Parser)]
#[command(name = "vodka", version, about = "VODKA - Run an Xbox Series title natively on Windows")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Make the pack of the title's shaders, and compile them for this graphics card.
    PrepareShaders {
        /// The title's folder (else `LARP_GAME_DIR`).
        path: Option<PathBuf>,
        /// Taken for the launcher's sake: the pack is the same for both.
        #[arg(long, value_enum, default_value_t = Console::SeriesX)]
        console: Console,
        /// Also compile the pipelines the title is known to create (alias for full).
        #[arg(long, conflicts_with = "prepare_mode")]
        pipelines: bool,
        /// Without either flag, or with `fast`, only the pack is made.
        #[arg(long, value_enum)]
        prepare_mode: Option<PrepareMode>,
    },
    /// Start the title.
    Run {
        /// The title's executable.
        exe: PathBuf,
        /// Without it, stop once everything the title needs is made.
        #[arg(long)]
        execute: bool,
        /// Whose settings the title takes: the smaller console's cost less.
        #[arg(long, value_enum, default_value_t = Console::SeriesX)]
        console: Console,
        /// The title's budget for streamed textures and geometry, in MB.
        #[arg(long, value_name = "MB")]
        stream_budget: Option<u64>,
        /// Taken for the launcher's sake; the engine goes by the system's budget.
        #[arg(long, value_name = "MB")]
        card_budget: Option<u64>,
        /// Arguments for the title, after `--`.
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Show the paths the environment gives (`LARP_GAME_DIR`, `LARP_CACHE_DIR`, `LARP_DATA_DIR`).
    Config,
    /// Tell NVIDIA's driver to keep more room for the title's shaders. Exit code 2: run it as administrator; 3: no NVIDIA driver.
    #[command(visible_alias = "nv-profile")]
    Nvprofile,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Console {
    SeriesX,
    SeriesS,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum PrepareMode {
    Fast,
    Balanced,
    Full,
}

fn main() -> ExitCode {
    // The baseline launcher inspects this marker before starting a v3 binary
    // on older CPUs. Leave custom builds targeting a lower baseline alone.
    #[cfg(all(
        target_arch = "x86_64",
        target_feature = "avx2",
        target_feature = "bmi1",
        target_feature = "bmi2",
        target_feature = "f16c",
        target_feature = "fma",
        target_feature = "lzcnt",
        target_feature = "movbe",
        target_feature = "popcnt",
        target_feature = "sse4.2",
        target_feature = "cmpxchg16b",
    ))]
    std::hint::black_box("VODKA-CPU:x86-64-v3;");
    let cli = Cli::parse();
    // (The whole marker, so link-time optimisation cannot drop its text.)
    eprintln!("vodka build version=\"{}\" build=\"{}\"", env!("CARGO_PKG_VERSION"), std::hint::black_box(BUILD_ID));
    match act(cli.command) {
        Ok(code) => {
            // (Windows' codes for crashes do not fit an `ExitCode`.)
            std::process::exit(code)
        }
        Err(why) => {
            eprintln!("vodka: {why}");
            ExitCode::FAILURE
        }
    }
}

fn act(command: Command) -> Result<i32, String> {
    match command {
        Command::PrepareShaders { path, console, pipelines, prepare_mode } => {
            let folder = path.or_else(|| std::env::var_os("LARP_GAME_DIR").map(PathBuf::from)).ok_or("which folder is the title in?")?;
            let game = game::Game::of(&folder)?;
            let pack = game.pack()?;
            let all = pipelines || prepare_mode.is_some_and(|m| m != PrepareMode::Fast);
            let compiled = if all { game.compile(console)? } else { 0 };
            pack.report(compiled);
            Ok(0)
        }
        Command::Run { exe, execute, console, stream_budget, card_budget, title_args } => {
            let game = game::Game::of(exe.parent().unwrap_or(&exe))?;
            game.pack()?;
            if card_budget.is_some() {
                eprintln!("vodka: this engine has no budget of its own for the card's memory; --card-budget is passed over");
            }
            if !execute {
                println!("everything is there; --execute starts the title");
                return Ok(0);
            }
            game.play(console, stream_budget, &title_args)
        }
        Command::Config => {
            for (name, value) in ["LARP_GAME_DIR", "LARP_CACHE_DIR", "LARP_DATA_DIR"].map(|n| (n, std::env::var_os(n))) {
                println!("{name} = {}", value.map_or("(not set)".into(), |v| v.to_string_lossy().into_owned()));
            }
            Ok(0)
        }
        Command::Nvprofile => Ok(hustler_pc::render::driver_profile(game::PROGRAM)),
    }
}

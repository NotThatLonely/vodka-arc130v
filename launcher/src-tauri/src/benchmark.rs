//! Run the published VIrage package and keep its results in the launcher folder.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{
    config::{self, Config, GAME_EXE},
    settings::{self, DEFAULT, SETTINGS, Values},
};

const VERSION: &str = "1.0.0";
const PACKAGE: &str = "virage-v1.0.0-win-x64";
const PACKAGE_URL: &str =
    "https://github.com/VIrage-bench/VIrage/releases/download/v1.0.0/virage-v1.0.0-win-x64.zip";
const SHA256: &str = "c1528d92e49456b59666bdcc07e840b0df37a76dd3feefb3b68e2f5c16348767";
/// The most other programs may use of the processor and of the graphics card, on average over a pass, in percent: VIrage's own limits.
const OTHERS_CPU: f64 = 15.0;
const OTHERS_GPU: f64 = 20.0;
const DISTURBED: &str = "Benchmark was disturbed by background load or window focus loss.";
const DOWNLOAD_LIMIT: u64 = 256 * 1024 * 1024;
pub const TRACKS: &[&str] = &[
    "virage-reference",
    "atlantic",
    "atlantic-day-night",
    "abismo-key-road",
    "vice-city-downtown-1",
    "atlantic-coast",
    "port-gellhorn-road",
    "jason-house",
    "fast-drive",
    "emerald-spring",
    OWN_TRACK,
    "enginehook-avenue",
];
/// VODKA's own track and the ones it is made of: VIrage's have fewer draws a frame than real play.
const OWN_TRACK: &str = "busy-streets";
const OWN_FILES: &[(&str, &str)] = &[
    (
        "enginehook-avenue.toml",
        include_str!("../tracks/enginehook-avenue.toml"),
    ),
    (
        "busy-streets.toml",
        include_str!("../tracks/busy-streets.toml"),
    ),
    (
        "zones/busy-south.toml",
        include_str!("../tracks/zones/busy-south.toml"),
    ),
    (
        "zones/busy-middle.toml",
        include_str!("../tracks/zones/busy-middle.toml"),
    ),
    (
        "zones/busy-north.toml",
        include_str!("../tracks/zones/busy-north.toml"),
    ),
];
/// Settings shown with each run, read from the run's settings and environment.
const SNAPSHOT: &[&str] = &[
    "resolution",
    "upscaler",
    "upscaler_mode",
    "texture_detail",
    "frame_generation",
    "frame_rate",
    "frame_pacing",
    "reflex",
    "frame_generator",
    "ray_reconstruction",
    "hdr",
];

#[derive(Default)]
pub struct Control {
    pub active: AtomicBool,
    cancel: Mutex<CancellationToken>,
}

impl Control {
    pub fn reset(&self) -> CancellationToken {
        let token = CancellationToken::new();
        *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = token.clone();
        token
    }

    pub fn stop(&self) {
        self.cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    track: String,
    repeats: u8,
    warmup: bool,
    uncapped: bool,
    variants: Vec<Variant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Variant {
    resolution: String,
    profile: String,
    upscaler: String,
    upscaler_mode: String,
    texture_detail: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    batch: String,
    variant: usize,
    repeat: u8,
    warmup: bool,
    warmed: bool,
    started: u64,
    duration: Option<u64>,
    track: String,
    status: String,
    message: Option<String>,
    settings: Values,
    vodka: String,
    virage: String,
    adapter: Option<String>,
    /// The whole run's figures, where VIrage's report has them for each pass only (since 1.0).
    #[serde(default)]
    summary: Option<Summary>,
}

#[derive(Deserialize, Serialize)]
struct Summary {
    #[serde(alias = "avg_fps")]
    fps_mean: f64,
    #[serde(alias = "p95_ms")]
    frametime_p95_ms: f64,
    #[serde(alias = "p99_ms")]
    frametime_p99_ms: f64,
}

#[derive(Deserialize, Serialize)]
struct Pass {
    name: String,
    summary: Option<Summary>,
    /// The pass's own document, from the run's folder (since 1.0).
    #[serde(default, skip_serializing)]
    document: Option<PathBuf>,
}

/// What a pass's own document says of the other programs, without the game and without Windows itself.
#[derive(Deserialize)]
struct Document {
    background: Others,
}

#[derive(Deserialize)]
struct Others {
    cpu_other_without_windows_avg_pct: Option<f64>,
    gpu_other_processes_avg_pct: Option<f64>,
}

#[derive(Deserialize)]
struct Track {
    sha256: String,
}

#[derive(Deserialize)]
struct Outcome {
    status: String,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct Report {
    track: Option<Track>,
    /// Complete before 1.0; without the percentiles since.
    summary: Option<serde_json::Value>,
    #[serde(default)]
    passes: Vec<Pass>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    id: String,
    #[serde(flatten)]
    meta: Metadata,
    track_hash: Option<String>,
    passes: Vec<Pass>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    active: bool,
    cache_ready: bool,
    virage_installed: bool,
    downloading: bool,
    virage_version: &'static str,
    runs: Vec<Entry>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn directories(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|ty| ty.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_metadata(dir: &Path, meta: &Metadata) -> Result<()> {
    let mut json = serde_json::to_vec_pretty(meta)?;
    json.push(b'\n');
    settings::atomic_write(&dir.join("vodka.json"), &json)
}

fn report<T: serde::de::DeserializeOwned>(dir: &Path) -> Option<T> {
    directories(dir)
        .into_iter()
        .find_map(|path| read_json(&path.join("run.json")))
}

/// The whole run's figures from the frame times of all its passes, and whether other programs disturbed one of them.
fn measured(dir: &Path) -> Option<(Summary, bool)> {
    let (report, run): (Report, _) = directories(dir)
        .into_iter()
        .find_map(|path| Some((read_json(&path.join("run.json"))?, path)))?;
    let (mut frames, mut disturbed) = (Vec::new(), false);
    for pass in &report.passes {
        let document = run.join(pass.document.as_ref()?);
        let others = read_json::<Document>(&document)?.background;
        disturbed |= others.cpu_other_without_windows_avg_pct.unwrap_or(0.0) > OTHERS_CPU
            || others.gpu_other_processes_avg_pct.unwrap_or(0.0) > OTHERS_GPU;
        for line in fs::read_to_string(document.with_extension("csv"))
            .ok()?
            .lines()
        {
            // Comments and the header come first: `frame_idx,elapsed_ms,dt_ms,…`.
            if line.starts_with(|c: char| c.is_ascii_digit()) {
                frames.push(line.split(',').nth(2)?.parse::<f64>().ok()?);
            }
        }
    }
    frames.sort_by(f64::total_cmp);
    // The nearest rank, as VIrage has it for a pass.
    let percentile = |part: f64| {
        let rank = (part * frames.len() as f64).ceil() as usize;
        frames.get(rank.saturating_sub(1)).copied()
    };
    let summary = Summary {
        fps_mean: 1000.0 * frames.len() as f64 / frames.iter().sum::<f64>(),
        frametime_p95_ms: percentile(0.95)?,
        frametime_p99_ms: percentile(0.99)?,
    };
    Some((summary, disturbed))
}

/// The engine's prepared shaders. This only detects existing work, not coverage for any particular settings.
fn cache_ready(root: &Path) -> bool {
    root.is_absolute()
        && fs::metadata(root.join("hustler/render.pack"))
            .is_ok_and(|file| file.is_file() && file.len() > 0)
}

pub fn overview(base: &Path, control: &Control, cache_dir: &Path) -> Overview {
    let active = control.active.load(Ordering::Acquire);
    let mut runs: Vec<_> = directories(&base.join("benchmarks"))
        .into_iter()
        .filter_map(|path| {
            let mut meta: Metadata = read_json(&path.join("vodka.json"))?;
            let saved = report::<Report>(&path);
            if !active && meta.status == "running" {
                meta.status = "interrupted".to_owned();
            }
            let id = path.file_name()?.to_str()?.to_owned();
            let (track_hash, passes) = saved.map_or((None, Vec::new()), |report| {
                if meta.summary.is_none() {
                    meta.summary = report
                        .summary
                        .and_then(|summary| serde_json::from_value(summary).ok());
                }
                (report.track.map(|track| track.sha256), report.passes)
            });
            Some(Entry {
                id,
                meta,
                track_hash,
                passes,
            })
        })
        .collect();
    runs.sort_by(|a, b| (&b.meta.started, &b.id).cmp(&(&a.meta.started, &a.id)));
    let virage_installed = complete(&virage_package(base));
    Overview {
        active,
        // Active runs poll history. Avoid scanning the cache during measurements.
        cache_ready: !active && cache_ready(cache_dir),
        virage_installed,
        downloading: active && !virage_installed,
        virage_version: VERSION,
        runs,
    }
}

pub fn run_directory(base: &Path, id: &str) -> Result<PathBuf> {
    let mut parts = Path::new(id).components();
    ensure!(
        matches!(parts.next(), Some(std::path::Component::Normal(name)) if name == id)
            && parts.next().is_none()
            && !id.contains(['/', '\\', ':'])
            && !id.ends_with([' ', '.']),
        "Invalid benchmark run ID"
    );
    let history = base.join("benchmarks");
    let dir = history.join(id);
    for path in [&history, &dir] {
        ensure!(
            crate::mods::metadata(path)?.is_some_and(|m| m.is_dir()),
            "Missing benchmark run"
        );
    }
    ensure!(
        crate::mods::metadata(&dir.join("vodka.json"))?.is_some_and(|m| m.is_file()),
        "Missing benchmark metadata"
    );
    Ok(dir)
}

pub fn delete_run(base: &Path, id: &str, control: &Control) -> Result<()> {
    ensure!(
        !control.active.load(Ordering::Acquire),
        "A benchmark is already running"
    );
    fs::remove_dir_all(run_directory(base, id)?)?;
    Ok(())
}

fn complete(dir: &Path) -> bool {
    dir.join("virage.exe").is_file()
        && dir.join("tools/virage.dll").is_file()
        && dir.join("manifest.json").is_file()
}

fn virage_package(base: &Path) -> PathBuf {
    base.join("benchmark-tools").join(PACKAGE)
}

fn install(base: &Path, cancel: &CancellationToken) -> Result<Option<PathBuf>> {
    let tools = base.join("benchmark-tools");
    let installed = virage_package(base);
    if complete(&installed) {
        return Ok(Some(installed));
    }
    ensure!(
        !installed.exists(),
        "The VIrage installation is incomplete. Remove {} and try again.",
        installed.display()
    );
    if cancel.is_cancelled() {
        return Ok(None);
    }
    fs::create_dir_all(&tools)?;
    let staging = tempfile::tempdir_in(&tools)?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(900))
        .user_agent(format!(
            "VODKA-Launcher/{}",
            crate::updater::CURRENT_VERSION
        ))
        .build()?;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let Some(archive) = download(client.get(PACKAGE_URL), cancel, &tools)? else {
        return Ok(None);
    };
    zip::ZipArchive::new(archive)?.extract(staging.path())?;
    let unpacked = staging.path().join(PACKAGE);
    ensure!(complete(&unpacked), "The VIrage archive is incomplete");
    if cancel.is_cancelled() {
        return Ok(None);
    }
    fs::rename(unpacked, &installed)?;
    Ok(Some(installed))
}

fn download(
    request: reqwest::RequestBuilder,
    cancel: &CancellationToken,
    tools: &Path,
) -> Result<Option<File>> {
    // As in runtime installation, dropping the transfer interrupts both a
    // stalled send and a stalled body read, and discards the partial file.
    let transfer = async {
        let mut response = request.send().await?.error_for_status()?;
        let mut archive = tempfile::tempfile_in(tools)?;
        let mut hash = Sha256::new();
        let mut bytes = 0u64;
        while let Some(chunk) = response.chunk().await? {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            bytes += chunk.len() as u64;
            ensure!(bytes <= DOWNLOAD_LIMIT, "The VIrage archive is too large");
            hash.update(&chunk);
            archive.write_all(&chunk)?;
        }
        let actual = format!("{:x}", hash.finalize());
        ensure!(
            actual.eq_ignore_ascii_case(SHA256),
            "SHA-256 mismatch for {PACKAGE}. Expected {SHA256}, received {actual}"
        );
        archive.seek(SeekFrom::Start(0))?;
        Ok::<_, anyhow::Error>(Some(archive))
    };
    let result = tauri::async_runtime::block_on(cancel.run_until_cancelled(transfer));
    if cancel.is_cancelled() {
        return Ok(None);
    }
    result.unwrap_or(Ok(None)).context("Downloading VIrage")
}

/// The run's configuration and the title settings it changes.
fn variant_config(
    base: &Config,
    variant: Option<&Variant>,
    uncapped: bool,
) -> Result<(Config, Values)> {
    let mut config = base.clone();
    // Measure rendered frames only: generated frames would inflate the result.
    let mut changes = Values::from([("frame_generation".to_owned(), "off".to_owned())]);
    if uncapped {
        config.launch.vsync = false;
        changes.insert("frame_pacing".into(), "off".into());
        changes.insert("frame_rate".into(), "unlimited".into());
    }
    if let Some(variant) = variant {
        if variant.resolution != "current" {
            config.launch.resolution = variant.resolution.clone();
        }
        match variant.profile.as_str() {
            "current" => (),
            "series-s" | "series-x" => config.launch.console = variant.profile.clone(),
            _ => anyhow::bail!("Unknown benchmark profile"),
        }
        for (key, value) in [
            ("upscaler", &variant.upscaler),
            ("upscaler_mode", &variant.upscaler_mode),
            ("texture_detail", &variant.texture_detail),
        ] {
            if value != "current" {
                changes.insert(key.to_owned(), value.clone());
            }
        }
    }
    config.validate()?;
    Ok((config, changes))
}

fn env_name(key: &str) -> Option<&'static str> {
    SETTINGS
        .iter()
        .find(|setting| setting.key == key)
        .and_then(|setting| setting.env)
}

/// What the core reads from a setting's launch variable.
fn launch_value(key: &str, value: &str) -> String {
    match key {
        // A numeric cap, 1 to 1000.
        "frame_rate" if value == "unlimited" => "1000".into(),
        // The render scale, not the mode's name.
        "upscaler_mode" => SETTINGS
            .iter()
            .find(|setting| setting.key == key)
            .and_then(|setting| setting.choices.iter().find(|choice| choice.text == value))
            .map_or_else(|| value.to_owned(), |choice| choice.value.to_string()),
        _ => value.to_owned(),
    }
}

fn env_value<'a>(command: &'a Command, name: &str) -> Option<&'a str> {
    command
        .get_envs()
        .find(|(var, _)| var.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| value)
        .and_then(OsStr::to_str)
}

/// Copy Play's environment onto the runner, apply the run's settings through
/// their launch variables and return what the run measures.
fn settings_for_run(
    runner: &mut Command,
    play: &Command,
    config: &Config,
    values: &Values,
    overrides: &Values,
) -> Values {
    for (name, value) in play.get_envs() {
        if let Some(value) = value {
            runner.env(name, value);
        } else {
            runner.env_remove(name);
        }
    }
    // Play can request XeSS generation separately from the common multiplier.
    runner.env("LARP_XESS_FG", "0");
    let mut snapshot = Values::from([("profile".into(), config.launch.console.clone())]);
    snapshot.insert(
        "vsync".into(),
        if config.launch.vsync { "on" } else { "off" }.into(),
    );
    for &key in SNAPSHOT {
        let name = env_name(key);
        let mut effective = name
            .and_then(|name| env_value(play, name))
            .or_else(|| values.get(key).map(String::as_str))
            .unwrap_or(DEFAULT)
            .to_owned();
        if let Some(value) = overrides.get(key) {
            effective.clone_from(value);
            if let Some(name) = name {
                runner.env_remove(name);
                if value != DEFAULT {
                    runner.env(name, launch_value(key, value));
                }
            }
        }
        snapshot.insert(key.to_owned(), effective);
    }
    snapshot.insert("dlss_preset".into(), config.launch.dlss_preset.clone());
    snapshot.insert("rr_preset".into(), config.launch.rr_preset.clone());
    snapshot
}

/// Play's core arguments between `--execute` and the title's own arguments.
fn port_args(play: &Command) -> Vec<String> {
    play.get_args()
        .filter_map(OsStr::to_str)
        .skip_while(|arg| *arg != "--execute")
        .skip(1)
        .take_while(|arg| *arg != "--")
        .map(|arg| format!("--arg={arg}"))
        .collect()
}

#[cfg(windows)]
fn supervise(mut command: Command, cancel: &CancellationToken) -> Result<()> {
    use std::{
        mem::size_of_val,
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
    };
    use windows::Win32::{
        Foundation::HANDLE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
            },
        },
    };
    // Keep the whole process tree together: the runner, the core and the game.
    let handle = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }?;
    let job = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    unsafe {
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?;
    }
    // The packaged runner starts a second process: assign the first before it can.
    command.creation_flags(CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0);
    let mut child = command.spawn().context("Starting VIrage")?;
    if let Err(error) = unsafe { AssignProcessToJobObject(handle, HANDLE(child.as_raw_handle())) } {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error).context("Supervising the VIrage process tree");
    }
    let threads = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }?;
    let _threads = unsafe { OwnedHandle::from_raw_handle(threads.0) };
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    unsafe { Thread32First(threads, &mut entry) }?;
    while entry.th32OwnerProcessID != child.id() {
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        unsafe { Thread32Next(threads, &mut entry) }.context("Finding VIrage's initial thread")?;
    }
    let initial = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) }?;
    let _initial = unsafe { OwnedHandle::from_raw_handle(initial.0) };
    let resumed = unsafe { ResumeThread(initial) };
    ensure!(
        resumed != u32::MAX,
        "Resuming VIrage: {}",
        std::io::Error::last_os_error()
    );
    loop {
        if cancel.is_cancelled() {
            drop(job);
            child.wait()?;
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "VIrage failed ({status})");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
}

#[cfg(windows)]
fn execute_run(
    runner: Command,
    cancel: &CancellationToken,
    dir: &Path,
    meta: &mut Metadata,
) -> Result<()> {
    write_metadata(dir, meta)?;
    let result = supervise(runner, cancel);
    // Preflight failures can have a reason without complete track or pass data.
    let saved = report::<Outcome>(dir);
    meta.duration = Some(now().saturating_sub(meta.started));
    if cancel.is_cancelled() {
        meta.status = "cancelled".into();
    } else if let Err(error) = &result {
        meta.status = if saved.as_ref().is_some_and(|r| r.status == "contaminated") {
            "contaminated"
        } else {
            "failed"
        }
        .into();
        let reason = saved.as_ref().and_then(|r| r.reason.as_deref());
        meta.message = match reason.map(str::trim).filter(|s| !s.is_empty()) {
            Some(reason) => Some(format!("{reason} ({error:#})")),
            None if meta.status == "contaminated" => None,
            None if saved.is_none() => Some(format!(
                "{error:#}. Open the run folder to inspect runner-errors.log."
            )),
            None => Some(format!("{error:#}")),
        };
    } else if let Some(report) = saved {
        meta.status = match report.status.as_str() {
            "complete" | "contaminated" | "cancelled" => report.status,
            _ => "failed".into(),
        };
        meta.message = report.reason.filter(|s| !s.trim().is_empty());
        if let Some((summary, disturbed)) = measured(dir) {
            meta.summary = Some(summary);
            if disturbed && meta.status == "complete" {
                meta.status = "contaminated".into();
            }
        }
    } else {
        meta.status = "failed".into();
        meta.message = Some(
            "VIrage produced no report. Open the run folder to inspect runner-errors.log.".into(),
        );
    }
    if meta.status == "contaminated" && meta.message.is_none() {
        meta.message = Some(DISTURBED.into());
    }
    write_metadata(dir, meta)?;
    if meta.status == "cancelled" {
        return Ok(());
    }
    if result.is_err() || meta.status == "failed" {
        anyhow::bail!("{}", meta.message.as_deref().unwrap_or("VIrage run failed"));
    }
    Ok(())
}

#[cfg(windows)]
pub fn run(
    base: &Path,
    config: &Config,
    request: &Request,
    cancel: &CancellationToken,
) -> Result<()> {
    ensure!(
        TRACKS.contains(&request.track.as_str()),
        "Unknown VIrage track"
    );
    ensure!(
        matches!(request.repeats, 1 | 3 | 5) && request.variants.len() <= 3,
        "Invalid benchmark series"
    );
    config.validate()?;
    let variants: Vec<_> = std::iter::once(None)
        .chain(request.variants.iter().map(Some))
        .map(|variant| variant_config(config, variant, request.uncapped))
        .collect::<Result<_>>()?;
    // Ordinary Win32 paths: a verbatim prefix would reach the game's virtual drive.
    let core = std::path::absolute(&config.paths.larp_exe)?;
    let game = std::path::absolute(config.paths.game_dir.join(GAME_EXE))?;
    let data = config::data_dir(&config.paths.data_dir)?;
    let title_settings = settings::read_optional(&settings::path(&data))?;
    let Some(package) = install(base, cancel)? else {
        return Ok(());
    };
    let scratch = tempfile::tempdir_in(base)?;
    let own = format!("{}.toml", request.track);
    let track = if OWN_FILES.iter().any(|(file, _)| *file == own) {
        write_own_track(&scratch.path().join("tracks"))?
    } else if matches!(
        request.track.as_str(),
        "virage-reference" | "atlantic" | "atlantic-day-night"
    ) {
        package.join("tracks")
    } else {
        package.join("tracks/zones")
    }
    .join(format!("{}.toml", request.track));
    ensure!(
        track.is_file(),
        "VIrage track is missing: {}",
        track.display()
    );
    let adapter = crate::hardware::detect().gpu;
    let history = base.join("benchmarks");
    fs::create_dir_all(&history)?;
    let batch = scratch
        .path()
        .file_name()
        .context("Invalid benchmark series directory")?
        .to_string_lossy()
        .into_owned();
    for (variant, (config, overrides)) in variants.into_iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        // The run's own copy of the title settings: the player's file is never changed.
        let isolated = scratch.path().join(variant.to_string());
        let ini = settings::path(&isolated);
        settings::atomic_write(&ini, title_settings.as_bytes())?;
        let values = settings::load(&isolated)?;
        let play = crate::process::benchmark_command(config.clone())?;
        // A fixed folder: LARP_MODS_DIR is part of the pipeline warm manifest's
        // identity, so a new path for every run would make the core rebuild
        // every pipeline at startup instead of reusing the previous run's list.
        let mods = base.join("benchmark-mods");
        let mut warmed = false;
        for repeat in u8::from(!request.warmup)..=request.repeats {
            if cancel.is_cancelled() {
                break;
            }
            fs::create_dir_all(&mods)?;
            clear_leftover_mod(&mods)?;
            let dir = tempfile::Builder::new()
                .prefix("run-")
                .tempdir_in(&history)?
                .keep();
            let mut runner = Command::new(package.join("virage.exe"));
            let snapshot = settings_for_run(&mut runner, &play, &config, &values, &overrides);
            isolate_mods(&mut runner, &mods);
            runner
                .current_dir(&package)
                .stdin(Stdio::null())
                .stdout(File::create(dir.join("runner.log"))?)
                .stderr(File::create(dir.join("runner-errors.log"))?)
                .env_remove("BENCHMARK_BOOT_FALLBACK")
                .env_remove("VIRAGE_SCOUT")
                .arg("--track")
                .arg(&track)
                .arg("--executable")
                .arg(&core)
                .arg("--game")
                .arg(&game)
                .arg("--title-settings")
                .arg(ini.parent().context("Missing settings directory")?)
                .arg("--runs")
                .arg(&dir)
                .arg("--cache")
                .arg(&config.paths.cache_dir)
                .arg("--mods-dir")
                .arg(&mods)
                .args(["--env-prefix", "LARP_", "--startup-timeout", "900"])
                // The runner takes the game for another program, as it is not the one it started: `measured` looks at the others instead.
                .args(["--max-background-cpu", "100", "--max-background-gpu", "100"])
                .args(port_args(&play));
            let mut meta = Metadata {
                batch: batch.clone(),
                variant,
                repeat,
                warmup: repeat == 0,
                warmed,
                started: now(),
                duration: None,
                track: request.track.clone(),
                status: "running".into(),
                message: None,
                settings: snapshot,
                vodka: crate::updater::CURRENT_VERSION.to_owned(),
                virage: VERSION.to_owned(),
                adapter: adapter.clone(),
                summary: None,
            };
            execute_run(runner, cancel, &dir, &mut meta)?;
            if meta.warmup {
                warmed = meta.status == "complete";
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn run(_: &Path, _: &Config, _: &Request, _: &CancellationToken) -> Result<()> {
    anyhow::bail!("VIrage requires Windows");
}

/// Puts VODKA's own track into `dir`, which is returned.
fn write_own_track(dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir.join("zones"))?;
    for (file, text) in OWN_FILES {
        fs::write(dir.join(file), text)?;
    }
    Ok(dir.to_owned())
}

// Load VIrage's DLL without inheriting the player's executable-side mods.
fn isolate_mods(runner: &mut Command, mods: &Path) {
    runner
        .env("LARP_MODS_DIR", mods)
        .env("LARP_MODS_DIR_ONLY", "1")
        .env_remove("LARP_NO_MODS");
}

/// VIrage refuses a mods folder that still holds its DLL or its tracks, as after
/// a stop. The core can keep the DLL open for a moment after the previous run's
/// game exits, so wait for it.
fn clear_leftover_mod(mods: &Path) -> Result<()> {
    let dll = mods.join("virage.dll");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match fs::remove_file(&dll) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) if std::time::Instant::now() >= deadline => {
                anyhow::bail!("Cannot remove {}: {e}", dll.display())
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
    for folder in ["virage-track", "VIrage"].map(|name| mods.join(name)) {
        if folder.is_dir() {
            fs::remove_dir_all(&folder)
                .with_context(|| format!("Cannot remove {}", folder.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_loads_only_the_benchmark_mods() {
        let mut runner = Command::new("virage.exe");
        runner
            .env("LARP_NO_MODS", "1")
            .env("LARP_MODS_DIR", "player");
        isolate_mods(&mut runner, Path::new("benchmark-mods"));
        assert_eq!(env_value(&runner, "LARP_MODS_DIR"), Some("benchmark-mods"));
        assert_eq!(env_value(&runner, "LARP_MODS_DIR_ONLY"), Some("1"));
        assert!(
            runner
                .get_envs()
                .any(|(key, value)| key == "LARP_NO_MODS" && value.is_none())
        );
    }

    #[test]
    fn cache_needs_a_nonempty_shader_pack() {
        let root = tempfile::tempdir().unwrap();
        let pack = root.path().join("hustler/render.pack");
        assert!(!cache_ready(root.path()));
        fs::create_dir(pack.parent().unwrap()).unwrap();
        fs::write(&pack, []).unwrap();
        assert!(!cache_ready(root.path()));
        fs::write(&pack, "compiled").unwrap();
        assert!(cache_ready(root.path()) && !cache_ready(Path::new("hustler")));
    }

    #[cfg(windows)]
    #[test]
    fn runner_exit_one_is_reported() {
        let control = Control::default();
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "exit", "1"]);
        let error = supervise(command, &control.reset())
            .unwrap_err()
            .to_string();
        assert!(error.contains("1"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn failed_warmup_stops_series_and_records_exit_code() {
        let base = tempfile::tempdir().unwrap();
        let history = base.path().join("benchmarks");
        fs::create_dir(&history).unwrap();
        let control = Control::default();
        let result = (|| -> Result<()> {
            for repeat in 0..=1 {
                let dir = history.join(format!("run-{repeat}"));
                fs::create_dir(&dir)?;
                let mut meta = Metadata {
                    batch: "test".into(),
                    variant: 0,
                    repeat,
                    warmup: repeat == 0,
                    warmed: false,
                    started: now(),
                    duration: None,
                    track: "jason-house".into(),
                    status: "running".into(),
                    message: None,
                    settings: Values::new(),
                    vodka: "test".into(),
                    virage: VERSION.into(),
                    adapter: None,
                    summary: None,
                };
                let mut runner = Command::new("cmd.exe");
                runner.args(["/C", "exit", "1"]);
                execute_run(runner, &control.reset(), &dir, &mut meta)?;
            }
            Ok(())
        })();
        assert!(result.unwrap_err().to_string().contains("1"));
        let history = overview(base.path(), &control, base.path());
        assert_eq!(history.runs.len(), 1);
        let warmup = &history.runs[0].meta;
        assert!(warmup.warmup);
        assert_eq!(warmup.status, "failed");
        assert!(warmup.message.as_deref().unwrap().contains("1"));
        assert!(
            warmup
                .message
                .as_deref()
                .unwrap()
                .contains("runner-errors.log")
        );
        assert!(report::<Outcome>(&base.path().join("benchmarks/run-0")).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn contaminated_exit_stops_the_series_and_keeps_the_reason() {
        let error = contaminated_exit(r#""Background CPU load too high""#, 19);
        assert!(error.contains("Background CPU load too high"), "{error}");
        assert!(error.contains("19"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn contaminated_exit_three_explains_a_missing_reason() {
        assert_eq!(contaminated_exit("null", 3), DISTURBED);
        assert_eq!(contaminated_exit(r#""   ""#, 3), DISTURBED);
    }

    #[cfg(windows)]
    fn contaminated_exit(reason: &str, code: u8) -> String {
        let base = tempfile::tempdir().unwrap();
        let history = base.path().join("benchmarks");
        fs::create_dir(&history).unwrap();
        let control = Control::default();
        let result = (|| -> Result<()> {
            for repeat in 1..=3 {
                let dir = history.join(format!("run-{repeat}"));
                fs::create_dir(&dir)?;
                fs::write(
                    dir.join("runner.cmd"),
                    format!(
                        "@echo off\r\nmkdir result\r\necho {{\"status\":\"contaminated\",\"reason\":{reason}}} >result\\run.json\r\nexit /b {code}\r\n"
                    ),
                )?;
                let mut runner = Command::new("cmd.exe");
                runner.current_dir(&dir).args(["/D", "/C", r".\runner.cmd"]);
                let mut meta = Metadata {
                    batch: "test".into(),
                    variant: 0,
                    repeat,
                    warmup: false,
                    warmed: false,
                    started: now(),
                    duration: None,
                    track: "jason-house".into(),
                    status: "running".into(),
                    message: None,
                    settings: Values::new(),
                    vodka: "test".into(),
                    virage: VERSION.into(),
                    adapter: None,
                    summary: None,
                };
                execute_run(runner, &control.reset(), &dir, &mut meta)?;
            }
            Ok(())
        })();
        let error = result.unwrap_err().to_string();
        let history = overview(base.path(), &control, base.path());
        assert_eq!(history.runs.len(), 1);
        assert_eq!(history.runs[0].meta.status, "contaminated");
        assert_eq!(
            history.runs[0].meta.message.as_deref(),
            Some(error.as_str())
        );
        error
    }

    #[test]
    fn only_existing_run_directories_can_be_managed() {
        let base = tempfile::tempdir().unwrap();
        let control = Control::default();
        let run = base.path().join("benchmarks/run-1");
        fs::create_dir_all(&run).unwrap();
        for other in [base.path().join("foo"), base.path().join("benchmarks/a/b")] {
            fs::create_dir_all(&other).unwrap();
            fs::write(other.join("vodka.json"), "{}").unwrap();
        }
        for drive in 'A'..='Z' {
            assert!(run_directory(base.path(), &format!(r"{drive}:\x")).is_err());
        }
        for id in ["../foo", "..", "a/b", "", "run-1"] {
            assert!(run_directory(base.path(), id).is_err());
            assert!(delete_run(base.path(), id, &control).is_err());
        }
        fs::write(run.join("vodka.json"), "{}").unwrap();
        for id in [
            "run-1/",
            "run-1/.",
            "run-1.",
            "run-1 ",
            r"run-1\",
            "run-1:stream",
        ] {
            assert!(run_directory(base.path(), id).is_err());
        }
        assert_eq!(run_directory(base.path(), "run-1").unwrap(), run);
        control.active.store(true, Ordering::Release);
        assert!(delete_run(base.path(), "run-1", &control).is_err());
        assert!(run.is_dir());
        control.active.store(false, Ordering::Release);
        delete_run(base.path(), "run-1", &control).unwrap();
        assert!(!run.exists());
    }

    #[test]
    fn installed_package_skips_download() {
        let base = tempfile::tempdir().unwrap();
        let control = Control::default();
        control.active.store(true, Ordering::Release);
        // An older version does not count: the new one is downloaded beside it.
        for version in ["0.7.3.post1", VERSION] {
            let status = overview(base.path(), &control, base.path());
            assert!(!status.virage_installed && status.downloading);
            let package = base
                .path()
                .join(format!("benchmark-tools/virage-v{version}-win-x64"));
            fs::create_dir_all(package.join("tools")).unwrap();
            for file in ["virage.exe", "tools/virage.dll", "manifest.json"] {
                fs::write(package.join(file), []).unwrap();
            }
        }
        let status = overview(base.path(), &control, base.path());
        assert!(status.virage_installed && !status.downloading);
        assert_eq!(status.virage_version, VERSION);
        assert_eq!(
            install(base.path(), &control.reset()).unwrap(),
            Some(virage_package(base.path()))
        );
    }

    #[test]
    fn a_report_of_1_0_gives_the_figures_of_all_its_passes_and_who_disturbed_them() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("benchmarks/run-1");
        let run = dir.join("20261229T000000Z-1");
        let write = |pass: u8, others: f64, frames: std::ops::RangeInclusive<u32>| {
            let folder = run.join(format!("virage/pass_{pass}"));
            fs::create_dir_all(&folder).unwrap();
            let rows: String = frames.map(|ms| format!("0,0,{ms}.0,0\n")).collect();
            fs::write(
                folder.join("run_01.csv"),
                format!("# 1\nframe_idx,elapsed_ms,dt_ms\n{rows}"),
            )
            .unwrap();
            fs::write(folder.join("run_01.json"), format!(
                r#"{{"background":{{"cpu_other_without_windows_avg_pct":{others},"gpu_other_processes_avg_pct":null}}}}"#
            )).unwrap();
        };
        fs::create_dir_all(&run).unwrap();
        let pass = |n: u8| {
            format!(
                r#"{{"name":"day","document":"virage/pass_{n}/run_01.json","summary":{{"frames":50,"avg_fps":30.5,"p95_ms":40.5,"p99_ms":50.5}}}}"#
            )
        };
        fs::write(run.join("run.json"), format!(
            r#"{{"status":"complete","reason":null,"track":{{"sha256":"ab"}},"summary":{{"frames":100,"duration_s":5.05,"fps_mean":19.8}},"passes":[{},{}]}}"#,
            pass(1), pass(2)
        )).unwrap();
        // 1 to 100 ms over both passes.
        write(1, 9.8, 51..=100);
        write(2, 14.9, 1..=50);
        let (summary, disturbed) = measured(&dir).unwrap();
        assert_eq!(
            (summary.frametime_p95_ms, summary.frametime_p99_ms),
            (95.0, 99.0)
        );
        assert!((summary.fps_mean - 1000.0 / 50.5).abs() < 1e-9 && !disturbed);
        write(2, 15.1, 1..=50);
        assert!(measured(&dir).unwrap().1);
        // The history shows what the run kept, and each pass with its own.
        fs::write(dir.join("vodka.json"), serde_json::json!({
            "batch": "a", "variant": 0, "repeat": 1, "warmup": false, "warmed": false, "started": 1,
            "duration": 5, "track": "atlantic", "status": "complete", "message": null, "settings": {},
            "vodka": "1", "virage": VERSION, "adapter": null, "summary": summary,
        }).to_string()).unwrap();
        let history = overview(base.path(), &Control::default(), base.path());
        assert_eq!(
            history.runs[0]
                .meta
                .summary
                .as_ref()
                .unwrap()
                .frametime_p95_ms,
            95.0
        );
        assert_eq!(
            history.runs[0].passes[1]
                .summary
                .as_ref()
                .unwrap()
                .frametime_p99_ms,
            50.5
        );
        fs::remove_file(run.join("virage/pass_2/run_01.csv")).unwrap();
        assert!(measured(&dir).is_none());
    }

    #[test]
    fn our_own_track_comes_with_all_it_is_made_of() {
        let base = tempfile::tempdir().unwrap();
        let dir = write_own_track(&base.path().join("tracks")).unwrap();
        let track = fs::read_to_string(dir.join(format!("{OWN_TRACK}.toml"))).unwrap();
        let parts: Vec<_> = track
            .lines()
            .filter_map(|line| line.strip_prefix("track = \"")?.strip_suffix('"'))
            .collect();
        // Busy Streets itself, and the track that is made of no others.
        assert_eq!(parts.len() + 2, OWN_FILES.len());
        assert!(
            parts
                .iter()
                .all(|part| dir.join(format!("{part}.toml")).is_file())
        );
    }

    #[test]
    fn a_stopped_run_leaves_nothing_in_the_way_of_the_next() {
        let mods = tempfile::tempdir().unwrap();
        fs::write(mods.path().join("virage.dll"), []).unwrap();
        fs::create_dir_all(mods.path().join("virage-track/zones")).unwrap();
        fs::create_dir(mods.path().join("VIrage")).unwrap();
        clear_leftover_mod(mods.path()).unwrap();
        assert_eq!(fs::read_dir(mods.path()).unwrap().count(), 0);
    }

    #[test]
    fn stop_interrupts_stalled_headers_and_partial_downloads() {
        use std::{io::Read, net::TcpListener, sync::mpsc};
        for partial in [false, true] {
            let base = tempfile::tempdir().unwrap();
            let control = Control::default();
            let cancel = control.reset();
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let request = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap()
                .get(format!("http://{}", server.local_addr().unwrap()));
            let (tx, rx) = mpsc::channel();
            thread::scope(|scope| {
                scope.spawn(|| {
                    tx.send(download(request, &cancel, base.path())).unwrap();
                });
                let (mut socket, _) = server.accept().unwrap();
                let mut buf = [0; 1024];
                assert!(socket.read(&mut buf).unwrap() > 0);
                if partial {
                    socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\nx")
                        .unwrap();
                }
                control.stop();
                assert!(
                    rx.recv_timeout(Duration::from_secs(2))
                        .unwrap()
                        .unwrap()
                        .is_none()
                );
            });
            assert_eq!(fs::read_dir(base.path()).unwrap().count(), 0);
            assert!(install(base.path(), &cancel).unwrap().is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn explicit_cancellation_is_recorded_separately() {
        let dir = tempfile::tempdir().unwrap();
        let control = Control::default();
        let cancel = control.reset();
        control.stop();
        let mut meta = Metadata {
            batch: "test".into(),
            variant: 0,
            repeat: 0,
            warmup: true,
            warmed: false,
            started: now(),
            duration: None,
            track: "jason-house".into(),
            status: "running".into(),
            message: None,
            settings: Values::new(),
            vodka: "test".into(),
            virage: VERSION.into(),
            adapter: None,
            summary: None,
        };
        let mut runner = Command::new("cmd.exe");
        runner.args(["/C", "exit", "1"]);
        execute_run(runner, &cancel, dir.path(), &mut meta).unwrap();
        let saved: Metadata = read_json(&dir.path().join("vodka.json")).unwrap();
        assert_eq!(saved.status, "cancelled");
        assert!(saved.message.is_none());
    }

    #[test]
    fn uncapped_runs_use_the_numeric_cap_and_never_generate_frames() {
        let mut base = Config::default();
        base.launch.vsync = true;
        let values = Values::from([("frame_pacing".into(), "on".into())]);
        let (config, overrides) = variant_config(&base, None, true).unwrap();
        assert!(!config.launch.vsync);
        let mut runner = Command::new("virage.exe");
        let snapshot = settings_for_run(
            &mut runner,
            Command::new("vodka.exe").env("LARP_XESS_FG", "3"),
            &config,
            &values,
            &overrides,
        );
        assert_eq!(env_value(&runner, "LARP_XESS_FG"), Some("0"));
        assert_eq!(snapshot["vsync"], "off");
        assert_eq!(snapshot["frame_pacing"], "off");
        assert_eq!(env_value(&runner, "LARP_FRAME_PACING"), Some("off"));
        assert_eq!(snapshot["frame_rate"], "unlimited");
        assert_eq!(snapshot["frame_generation"], "off");
        assert_eq!(env_value(&runner, "LARP_FRAME_RATE"), Some("1000"));
        assert_eq!(env_value(&runner, "LARP_FRAME_GENERATION"), Some("off"));

        let (config, overrides) = variant_config(&base, None, false).unwrap();
        assert!(config.launch.vsync);
        let mut runner = Command::new("virage.exe");
        let snapshot = settings_for_run(
            &mut runner,
            &Command::new("vodka.exe"),
            &config,
            &values,
            &overrides,
        );
        assert_eq!(snapshot["vsync"], "on");
        assert_eq!(snapshot["frame_pacing"], "on");
        assert_eq!(env_value(&runner, "LARP_FRAME_PACING"), None);
        assert_eq!(env_value(&runner, "LARP_FRAME_RATE"), None);
    }

    #[test]
    fn the_core_arguments_reach_virage_without_the_title_arguments() {
        let mut play = Command::new("vodka.exe");
        play.args([
            "run",
            "game.exe",
            "--execute",
            "--console",
            "series-x",
            "--",
            "-skipToIIS",
        ]);
        assert_eq!(port_args(&play), ["--arg=--console", "--arg=series-x"]);
    }

    #[test]
    fn the_upscaler_mode_reaches_the_core_as_its_render_scale() {
        assert_eq!(launch_value("upscaler_mode", "performance"), "0.5");
        assert_eq!(launch_value("upscaler", "dlss"), "dlss");
    }

    #[test]
    fn a_variant_changes_only_what_it_names() {
        let variant = Variant {
            resolution: "current".into(),
            profile: "series-x".into(),
            upscaler: "dlss".into(),
            upscaler_mode: "current".into(),
            texture_detail: "current".into(),
        };
        let (config, overrides) =
            variant_config(&Config::default(), Some(&variant), false).unwrap();
        assert_eq!(config.launch.console, "series-x");
        assert_eq!(overrides.get("upscaler").map(String::as_str), Some("dlss"));
        assert!(!overrides.contains_key("upscaler_mode"));
        assert!(!overrides.contains_key("frame_rate"));
    }
}

//! The game on a PC.
//!
//! The game's program was built for a console: its engine speaks to that one's graphics chip, memory, files, sound and system. Here is what stands in
//! the place of all these parts, inside the program: PC code that does what the engine asks for with Windows, Direct3D 12 and nothing else. Nothing is
//! translated on the way, and nothing here knows what the console would have done with an answer.
//!
//! * [`start`]: from Windows' first call into our library to the engine's own entry point.
//! * [`render`]: everything that is drawn (`docs/PC_RENDER.md`).
//! * [`system`]: memory, files, saves, the user, the window, threads, the network (`docs/PC_SYSTEM.md`). Input and sound are crates of their own
//!   (`hustler-input`, `hustler-sound`).
//! * [`engine`]: what is changed in the engine itself: mistakes of its own, sizes, and what the settings ask of it. [`settings`]: the player's file.
//!   [`scale`]: the size it draws in.
//! * [`panels`]: figures and the settings' menu over the picture.
//! * [`scene`]: scripted scenes for tests. [`mods`]: libraries of others beside the program.
//!
//! [`title`] names the build all addresses are of; [`d3d`] is what every caller of Direct3D shares.
pub mod d3d;
pub mod engine;
pub mod mods;
pub mod panels;
pub mod render;
pub mod scale;
pub mod scene;
mod session;
pub mod settings;
pub mod start;
pub mod system;
pub mod title;

/// The PC's physical memory in bytes (0 if Windows does not say).
pub(crate) fn physical_memory() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a plain question; the structure says how large it is.
    unsafe {
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut all) == 0 { 0 } else { all.ullTotalPhys }
    }
}

/// The low-RAM profile: what is kept in ordinary memory for the next who may want it (pipelines, reads, staged textures) is kept in smaller amounts.
/// A card that shares memory with the processor has only what the processor leaves it, so on a PC with little memory every kept megabyte counts twice.
/// On by itself below 20 GiB; `LARP_LOW_RAM=1` or `0` says it in its place.
pub(crate) fn low_ram() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("LARP_LOW_RAM").as_deref().map(str::trim) {
        Ok("1" | "on" | "true" | "yes") => true,
        Ok("0" | "off" | "false" | "no") => false,
        _ => {
            let memory = physical_memory();
            memory != 0 && memory < 20 << 30
        }
    })
}

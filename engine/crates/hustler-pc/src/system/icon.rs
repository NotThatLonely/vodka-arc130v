//! VODKA's mark for a window: on its title, in the taskbar and with Alt+Tab.
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// The launcher's: the mark in several sizes.
const FILE: &[u8] = include_bytes!("../../../../../launcher/src-tauri/icons/icon.ico");

/// The smallest picture of the file that is at least `side` wide, or else the largest.
fn picture(side: i32) -> &'static [u8] {
    let number = |at: usize| u32::from_le_bytes([FILE[at], FILE[at + 1], FILE[at + 2], FILE[at + 3]]) as usize;
    let entries = FILE[6..].as_chunks::<16>().0.iter().take(FILE[4].into()).enumerate();
    // (256 does not fit into the byte, and is a nought.)
    let sides = entries.map(|(i, of)| (if of[0] == 0 { 256 } else { i32::from(of[0]) }, 6 + 16 * i));
    let (_, entry) = sides.min_by_key(|&(is, _)| if is >= side { is } else { 10_000 - is }).expect("a file with pictures");
    &FILE[number(entry + 12)..][..number(entry + 8)]
}

/// Gives it to a window of the calling thread.
pub(crate) fn give(window: HWND) {
    for (which, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
        // SAFETY: plain questions, and a picture of the file above; the icon stays as long as the program does.
        unsafe {
            let side = GetSystemMetricsForDpi(metric, GetDpiForWindow(window).max(96));
            let of = picture(side);
            let icon = CreateIconFromResourceEx(of.as_ptr(), of.len() as u32, 1, 0x0003_0000, side, side, LR_DEFAULTCOLOR);
            if !icon.is_null() {
                SendMessageW(window, WM_SETICON, which as usize, icon as isize);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_takes_the_picture_of_each_size() {
        for (side, is) in [(16, 16), (20, 24), (32, 32), (40, 48), (64, 64), (100, 128), (256, 256), (400, 256)] {
            let of = picture(side);
            // (PNG: its width stands at 16.)
            assert_eq!((&of[1..4], i32::from_be_bytes(of[16..20].try_into().unwrap())), (&b"PNG"[..], is), "{side}");
            // SAFETY: as in `give`.
            unsafe {
                let icon = CreateIconFromResourceEx(of.as_ptr(), of.len() as u32, 1, 0x0003_0000, side, side, LR_DEFAULTCOLOR);
                assert!(!icon.is_null());
                DestroyIcon(icon);
            }
        }
    }
}

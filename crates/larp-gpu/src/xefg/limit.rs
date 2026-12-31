//! Raises the most frames XeSS FG generates to one of the title's from 3 to 5 (6x).
//!
//! The library sizes and checks everything by one function, `max(3, override)`, and its settings hold that override
//! with a flag. This sets both in the memory of the loaded library. No file and no code of it changes. The functions
//! are found by their bytes, the same in 1.3.1 and in the driver's 1.3.3; another build that does not match keeps 4x.
//!
//! That the settings hold such an override was found by FakeMichau's dlssg-to-xefg (GPL-3.0).

use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW};
use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Where the library keeps it, as offsets in its image: the getter of its settings, and in those the flag and count.
#[derive(Debug, PartialEq, Eq)]
struct Fields {
    settings: usize,
    set: usize,
    count: usize,
}

/// The start of the function, `None` for a byte that differs between builds.
const MOST: [Option<u8>; 43] = {
    const fn b(v: u8) -> Option<u8> {
        Some(v)
    }
    const X: Option<u8> = None;
    [
        b(0x48), b(0x89), b(0x5c), b(0x24), b(0x08), b(0x57), b(0x48), b(0x83), b(0xec), b(0x20), // the prologue
        b(0x48), b(0x8b), b(0xf9), b(0xbb), b(0x03), b(0x00), b(0x00), b(0x00), // mov rdi, rcx; mov ebx, 3
        b(0xe8), X, X, X, X, b(0x84), b(0xc0), b(0x74), X, // call set; test al, al; je
        b(0x48), b(0x8b), b(0xcf), b(0xe8), X, X, X, X, // mov rcx, rdi; call count
        b(0x3b), b(0xc3), b(0x0f), b(0x47), b(0xd8), b(0x8b), b(0xc3), b(0x48), // cmp eax, ebx; cmova ebx, eax
    ]
};

fn u32_at(image: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(image.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// Where the call or jump at `at` (opcode `op`) goes.
fn target(image: &[u8], at: usize, op: u8) -> Option<usize> {
    (*image.get(at)? == op).then_some(())?;
    (at + 5).checked_add_signed(u32_at(image, at + 1)? as i32 as isize)
}

/// [`target`] of a call, through the jump that the linker puts between.
fn called(image: &[u8], at: usize) -> Option<usize> {
    let to = target(image, at, 0xe8)?;
    Some(target(image, to, 0xe9).unwrap_or(to))
}

/// The offset a getter of one field reads: `code`, the offset, `ret`.
fn field(image: &[u8], getter: usize, code: &[u8]) -> Option<usize> {
    let at = getter + code.len();
    (image.get(getter..at)? == code && *image.get(at + 4)? == 0xc3).then_some(())?;
    // The settings are some 500 bytes; anything far past them is not this field.
    u32_at(image, at).map(|v| v as usize).filter(|&v| v < 0x1000)
}

fn find(image: &[u8]) -> Option<Fields> {
    let mut found = image
        .windows(MOST.len())
        .enumerate()
        .filter(|(_, w)| w[0] == 0x48 && MOST.iter().zip(*w).all(|(want, have)| want.is_none_or(|v| v == *have)))
        .map(|(at, _)| at);
    let most = found.next()?;
    if found.next().is_some() {
        return None;
    }
    // Its callers do `call settings; mov rcx, rax; call most`.
    let mut settings = None;
    for at in 0..image.len().saturating_sub(13) {
        if image[at] == 0xe8 && image[at + 5..at + 9] == [0x48, 0x8b, 0xc8, 0xe8] && called(image, at + 8) == Some(most) {
            let getter = called(image, at)?;
            if settings.is_some_and(|known| known != getter) {
                return None;
            }
            settings = Some(getter);
        }
    }
    Some(Fields {
        settings: settings?,
        set: field(image, called(image, most + 18)?, &[0x0f, 0xb6, 0x81])?,
        count: field(image, called(image, most + 30)?, &[0x8b, 0x81])?,
    })
}

/// Lets contexts made from now on generate `most` frames to one of the title's. On Arc the driver's copy of the
/// library does the work once a context was made, and the one beside the game only passes calls on.
pub(super) fn raise(most: u32) -> Result<(), String> {
    let mut raised = false;
    for name in [windows_sys::w!("igxess_fg.dll"), windows_sys::w!("libxess_fg.dll")] {
        let mut module = std::ptr::null_mut();
        // SAFETY: a terminated name and room for the handle. Pinned, so that it stays when its contexts go.
        if unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN, name, &mut module) } == 0 {
            continue;
        }
        let mut info = MODULEINFO { lpBaseOfDll: std::ptr::null_mut(), SizeOfImage: 0, EntryPoint: std::ptr::null_mut() };
        // SAFETY: a loaded module and room for the answer.
        if unsafe { GetModuleInformation(GetCurrentProcess(), module, &mut info, size_of::<MODULEINFO>() as u32) } == 0 {
            return Err("the library's size is not known".into());
        }
        // SAFETY: the pinned module's image, mapped as a whole. Its data may change meanwhile, its code does not,
        // and every offset taken from here is one of code.
        let image = unsafe { std::slice::from_raw_parts(info.lpBaseOfDll.cast::<u8>(), info.SizeOfImage as usize) };
        let fields = find(image).ok_or("this build of Intel's library is not known")?;
        // SAFETY: the getter takes nothing and gives the process's settings, made on its first call. Both fields
        // lie in them, as the library's own getters read them.
        unsafe {
            let getter: unsafe extern "C" fn() -> *mut u8 = std::mem::transmute(info.lpBaseOfDll.cast::<u8>().add(fields.settings));
            let settings = getter();
            if settings.is_null() {
                return Err("the library has no settings".into());
            }
            // Set by the library itself: it holds the count down (an old XeLL) or a driver profile chose one.
            if settings.add(fields.set).read() != 0 && settings.add(fields.count).cast::<u32>().read_unaligned() != most {
                return Err("the library already holds the count to one of its own".into());
            }
            settings.add(fields.count).cast::<u32>().write_unaligned(most);
            settings.add(fields.set).write(1);
        }
        tracing::info!(?fields, most, driver = !raised, "XeSS frame generation: limit raised");
        raised = true;
    }
    if raised { Ok(()) } else { Err("Intel's library is not loaded".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
        image[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn jump(image: &mut [u8], at: usize, op: u8, to: usize) {
        image[at] = op;
        put(image, at + 1, &(to as i32 - at as i32 - 5).to_le_bytes());
    }

    fn library() -> Vec<u8> {
        let mut image = vec![0xcc; 0x400];
        let most: Vec<u8> = MOST.iter().map(|b| b.unwrap_or(0)).collect();
        put(&mut image, 0x100, &most);
        jump(&mut image, 0x112, 0xe8, 0x20); // set, through a jump
        jump(&mut image, 0x20, 0xe9, 0x200);
        jump(&mut image, 0x11e, 0xe8, 0x210); // count
        put(&mut image, 0x200, &[0x0f, 0xb6, 0x81, 0x88, 0x01, 0, 0, 0xc3]);
        put(&mut image, 0x210, &[0x8b, 0x81, 0x8c, 0x01, 0, 0, 0xc3]);
        jump(&mut image, 0x300, 0xe8, 0x3c0); // a caller
        put(&mut image, 0x305, &[0x48, 0x8b, 0xc8]);
        jump(&mut image, 0x308, 0xe8, 0x100);
        image
    }

    #[test]
    fn the_override_is_found_only_in_a_library_that_matches() {
        assert_eq!(find(&library()), Some(Fields { settings: 0x3c0, set: 0x188, count: 0x18c }));
        for (at, what) in [(0x10e, "another limit"), (0x201, "another getter"), (0x207, "a longer getter"), (0x308, "no caller")] {
            let mut image = library();
            image[at] ^= 1;
            assert_eq!(find(&image), None, "{what}");
        }
        let mut twice = library();
        twice.extend(library());
        assert_eq!(find(&twice), None);
        assert_eq!(find(&[]), None);
        assert_eq!(find(&library()[..0x130]), None);
    }
}

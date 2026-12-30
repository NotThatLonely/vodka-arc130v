//! Which of the engine's pictures lie on the same memory, found out faster.
//!
//! The pictures of a frame that are not needed at the same time share memory, in pages of 64 KiB. When the engine makes them all anew (its "frame
//! reset": another size of the picture, another setting) it tells each picture of the ones behind it in the list that share a page with it, and looks
//! for those by comparing every page of the one with every page of the other: for some 900 pictures that was 370 of the 1,490 ms the game stood still
//! on an Arc B390 (a third of it there; the rest is the driver's, and ours). Here the pages of the one are marked, and the others' are looked up.
use std::cell::RefCell;

/// From here on until [`PAST`] the engine's loop over the pictures behind one: in `rax` its number, in `rsi` the next, in `r13` how many there are,
/// in `r15` the list, in `edx` how many were found; at `rbp + 10h` the pages, at `rbp + 18h` the found ones.
const LOOP: usize = 0x0247_4220;
/// How it begins: `mov r9, rsi; lea r10, [r9 + r9 * 2]; mov r11d, [r15 + r10 * 8 + 8]; cmp r11d, 10000h; jb ..`
const HAS: [u8; 29] = [
    0x49, 0x89, 0xF1, 0x4F, 0x8D, 0x14, 0x49, 0x47, 0x8B, 0x5C, 0xD7, 0x08, 0x41, 0x81, 0xFB, 0x00, 0x00, 0x01, 0x00, 0x72, 0x74, 0x4F, 0x8D, 0x14, 0xD7, 0x41, 0xC1, 0xEB, 0x10,
];
const PAST: usize = 0x0247_42B5;

/// A picture in the engine's list.
#[repr(C)]
struct Picture {
    object: *const u64,
    bytes: u32,
    _more: [u32; 3],
}

impl Picture {
    /// # Safety
    /// `pages` are this picture's.
    unsafe fn pages<'a>(&self, pages: *const u64) -> &'a [u64] {
        match self.bytes as usize >> 16 {
            0 => &[],
            // SAFETY: by contract; the engine has written as many as the picture has bytes for.
            n => unsafe { std::slice::from_raw_parts(pages, n) },
        }
    }
}

/// Writes the objects of the pictures behind number `one` that share a page with it to `found`, which has `count` already; how many it has then.
unsafe extern "system" fn sharing(pictures: *const Picture, mut count: u32, one: usize, all: usize, pages: *const *const u64, found: *mut u64) -> u32 {
    thread_local!(static MARKED: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) });
    MARKED.with_borrow_mut(|marked| {
        // SAFETY: the engine's list of `all` pictures, with a list of pages for each, and room for them all in `found`.
        unsafe {
            let its = (*pictures.add(one)).pages(*pages.add(one));
            let most = its.iter().max().map_or(0, |&page| page as usize + 1);
            if marked.len() < most {
                marked.resize(most, false);
            }
            its.iter().for_each(|&page| marked[page as usize] = true);
            for other in one + 1..all {
                let picture = &*pictures.add(other);
                if picture.pages(*pages.add(other)).iter().any(|&page| marked.get(page as usize) == Some(&true)) {
                    found.add(count as usize).write(*picture.object);
                    count += 1;
                }
            }
            its.iter().for_each(|&page| marked[page as usize] = false);
        }
    });
    count
}

/// The call of `ours` in the loop's place.
fn call(ours: usize) -> Vec<u8> {
    let mut code = vec![
        0x48, 0x83, 0xEC, 0x30, // sub rsp, 30h
        0x48, 0x8B, 0x4D, 0x10, 0x48, 0x89, 0x4C, 0x24, 0x20, // the pages
        0x48, 0x8B, 0x4D, 0x18, 0x48, 0x89, 0x4C, 0x24, 0x28, // the found ones
        0x4C, 0x89, 0xF9, // mov rcx, r15
        0x49, 0x89, 0xC0, // mov r8, rax
        0x4D, 0x89, 0xE9, // mov r9, r13
        0x48, 0xB8, // mov rax, ours
    ];
    code.extend(ours.to_le_bytes());
    code.extend([
        0xFF, 0xD0, // call rax
        0x89, 0xC2, // mov edx, eax
        0x48, 0x83, 0xC4, 0x30, // add rsp, 30h
    ]);
    let left = PAST - LOOP - code.len() - 2;
    code.extend([0xEB, left as u8]);
    code
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    const WHAT: &str = "the pictures that share memory";
    let code = call(sharing as *const () as usize);
    // SAFETY: the engine's code, which nobody runs yet: all of it is the loop's.
    let old = unsafe { std::slice::from_raw_parts((base + LOOP) as *const u8, code.len()) }.to_vec();
    if !old.starts_with(&HAS) {
        return Err(format!("the engine: {WHAT} at +{LOOP:#x} are looked for in another way"));
    }
    // SAFETY: by contract.
    unsafe { super::change(base, LOOP, &old, &code, WHAT) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the engine's own loop: every page of the one against every page of the other.
    fn slowly(lists: &[Vec<u64>], one: usize) -> Vec<u64> {
        (one + 1..lists.len()).filter(|&other| lists[one].iter().any(|page| lists[other].contains(page))).map(|other| other as u64 + 100).collect()
    }

    #[test]
    fn the_same_pictures_are_found_as_by_comparing_all_with_all() {
        let mut seed = 7u64;
        let mut next = |most: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % most
        };
        let lists: Vec<Vec<u64>> = (0..120).map(|_| (0..next(9)).map(|_| next(400)).collect()).collect();
        let names: Vec<u64> = (0..lists.len() as u64).map(|n| n + 100).collect();
        let pictures: Vec<Picture> = lists.iter().zip(&names).map(|(l, object)| Picture { object, bytes: (l.len() as u32) << 16 | 5, _more: [0; 3] }).collect();
        let pages: Vec<*const u64> = lists.iter().map(|l| l.as_ptr()).collect();
        for one in 0..lists.len() {
            let mut found = vec![0u64; lists.len() + 1];
            // SAFETY: lists as the engine has them, with room for all.
            let count = unsafe { sharing(pictures.as_ptr(), 1, one, lists.len(), pages.as_ptr(), found.as_mut_ptr()) };
            assert_eq!(found[1..count as usize], slowly(&lists, one), "{one}");
        }
        assert_eq!(size_of::<Picture>(), 24);
    }

    #[test]
    fn the_call_fits_in_the_loops_place_and_ends_behind_it() {
        let code = call(0x1122_3344_5566_7788);
        assert!(code.len() <= PAST - LOOP);
        assert_eq!(LOOP + code.len() + code[code.len() - 1] as usize, PAST);
    }
}

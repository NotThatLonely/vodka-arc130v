//! Memory of the game's that the card can be shown where it lies ("Memory" in docs/PC_SYSTEM.md).
//!
//! The console's processors see the same memory. Here the card sees of the game's what the renderer opens for it (`render::space`), and
//! Windows opens memory in two ways, each with a catch. By its address: then it reads the first byte of every page and writes it back, and
//! what another thread wrote there in between is lost. (The engine's heap for small blocks keeps its books in just those places. It lost a
//! step of them now and then, and two threads had the same block.) By the handle of a section: then nobody's bytes are touched, but Windows
//! keeps the section for good, whatever is closed and even when the process is gone: each start of the game cost the PC 2 GB until its next.
//!
//! So a piece is opened by its address when it is new. Before anybody has it, there is nothing in it to lose.
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{OnceLock, PoisonError, RwLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Device13, ID3D12Heap, ID3D12Pageable};
use windows::core::Interface;

use super::memory::{PAGE, commit, range};
use crate::d3d::err;
use crate::render::slow::{self, On};

/// Whole pages of 64 KiB, and the heap they are for the card (none: there was no card when they were new). They stay as long as the process does.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) heap: Option<ID3D12Heap>,
}

/// By where they begin.
static PIECES: RwLock<BTreeMap<usize, Piece>> = RwLock::new(BTreeMap::new());
/// Who opens them.
static CARD: OnceLock<ID3D12Device13> = OnceLock::new();

/// What is new from here on is opened with this device.
pub(crate) fn open_with(device: &ID3D12Device) -> Result<(), String> {
    let device = device.cast().map_err(err("a device that opens memory in place"))?;
    CARD.get_or_init(|| device);
    Ok(())
}

/// The piece an address lies in. (None: nothing is there, or it came from somewhere else.)
pub(crate) fn around(address: usize) -> Option<Piece> {
    let pieces = PIECES.read().unwrap_or_else(PoisonError::into_inner);
    pieces.range(..=address).next_back().map(|(_, piece)| piece).filter(|piece| address < piece.to).cloned()
}

/// New memory in one piece, whole pages of 64 KiB. Its addresses begin on `align` (0: on such a page).
pub(crate) fn new(bytes: usize, align: usize) -> Option<usize> {
    let bytes = bytes.next_multiple_of(PAGE);
    range(bytes, align, false).filter(|&at| fill(at, bytes))
}

/// Memory in one piece behind whole pages of a range that have none.
pub(super) fn fill(at: usize, bytes: usize) -> bool {
    if !commit(at, bytes) {
        return false;
    }
    let began = Instant::now();
    let heap = CARD.get().and_then(|card| match opened(card, at, bytes) {
        Ok(heap) => Some(heap),
        Err(e) => {
            tracing::error!("memory: the card cannot be shown {bytes:#x} bytes at {at:#x}: {e}");
            None
        }
    });
    slow::spent(On::Memory, began.elapsed());
    PIECES.write().unwrap_or_else(PoisonError::into_inner).insert(at, Piece { from: at, to: at + bytes, heap });
    true
}

fn opened(card: &ID3D12Device13, at: usize, bytes: usize) -> windows::core::Result<ID3D12Heap> {
    // SAFETY: memory of ours that nobody else knows of yet.
    unsafe {
        let heap: ID3D12Heap = card.OpenExistingHeapFromAddress1(at as *const c_void, bytes)?;
        // (Much of it the card is never shown: until it is, Windows may do with the pages as with any other. See `render::space`.)
        card.Evict(&[Some(heap.cast::<ID3D12Pageable>()?)])?;
        Ok(heap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_leads_to_its_piece() {
        let at = new(3 * PAGE + 1, 2 << 20).unwrap();
        assert!(at.is_multiple_of(2 << 20) && at >= 1 << 32 && at + 4 * PAGE < 1 << 40);
        let piece = around(at + 4 * PAGE - 1).unwrap();
        assert_eq!((piece.from, piece.to), (at, at + 4 * PAGE));
        assert!(around(at - 1).is_none_or(|p| p.from != at) && around(at + 4 * PAGE).is_none_or(|p| p.from != at));
        // SAFETY: memory of this test's: it is there to its last byte, and empty.
        unsafe {
            let last = (at + 4 * PAGE - 1) as *mut u8;
            assert_eq!(last.read(), 0);
            last.write(5);
        }
    }

    #[test]
    fn pieces_fill_a_range_in_any_order() {
        let at = range(16 * PAGE, 0, false).unwrap();
        // From the middle, up to its neighbours, at both ends, and one that is all there is between two others.
        for (first, pages) in [(6, 2), (8, 1), (0, 1), (15, 1), (3, 3), (1, 2)] {
            assert!(around(at + first * PAGE).is_none() && fill(at + first * PAGE, pages * PAGE), "pages {first} to {}", first + pages);
            let piece = around(at + (first + pages) * PAGE - 1).unwrap();
            assert_eq!((piece.from, piece.to), (at + first * PAGE, at + (first + pages) * PAGE));
            // SAFETY: memory of this test's.
            unsafe { ((at + first * PAGE) as *mut usize).write(first) };
        }
        assert!(around(at + 9 * PAGE).is_none() && around(at + 14 * PAGE).is_none());
        // SAFETY: as above.
        assert!([0, 1, 3, 6, 8, 15].iter().all(|&first| unsafe { ((at + first * PAGE) as *const usize).read() } == first));
    }

    /// Whether what other threads count stays, when the card is given the memory, writes right beside it, and has it taken away again.
    #[test]
    #[ignore = "needs a card; says what its driver does"]
    fn nothing_is_lost_that_others_write_meanwhile() {
        use crate::render::testgpu::{Gpu, committed};
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
        use windows::Win32::Graphics::Direct3D12::*;
        const PAGES: usize = 4096;
        const THREADS: usize = 12;
        let gpu = Gpu::get().unwrap();
        let device: ID3D12Device13 = gpu.device.cast().unwrap();
        let bytes = PAGES << 12;
        let at = range(bytes, 0, false).unwrap();
        assert!(commit(at, bytes));
        // The card's word is the first of each page, and the threads' is one of the others in the same 64 bytes.
        let count = |what: &str, word: usize, turn: &dyn Fn()| {
            // SAFETY: memory of this test's, whole words.
            let words = || (0..PAGES).map(|p| unsafe { &*((at + (p << 12) + word * 8) as *const AtomicU64) });
            words().for_each(|w| w.store(0, Relaxed));
            let (stop, done) = (AtomicBool::new(false), AtomicU64::new(0));
            std::thread::scope(|scope| {
                for _ in 0..THREADS {
                    scope.spawn(|| {
                        let mut mine = 0;
                        while !stop.load(Relaxed) {
                            words().for_each(|w| {
                                w.fetch_add(1, Relaxed);
                            });
                            mine += PAGES as u64;
                        }
                        done.fetch_add(mine, Relaxed);
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
                for _ in 0..50 {
                    turn();
                }
                stop.store(true, Relaxed);
            });
            let there = words().map(|w| w.load(Relaxed)).fold(0u64, u64::wrapping_add);
            let lost = done.load(Relaxed).wrapping_sub(there) as i64;
            println!("{what}: {lost} of {} counts lost in 50 turns", done.load(Relaxed));
            lost
        };
        // SAFETY: memory that stays, a heap and a buffer over it, and writes inside the buffer.
        unsafe {
            let open = || device.OpenExistingHeapFromAddress1::<ID3D12Heap>(at as *const c_void, bytes).unwrap();
            let heap = open();
            let its = [Some(heap.cast::<ID3D12Pageable>().unwrap())];
            count("opened by its address", 0, &|| drop(open()));
            count("nothing done", 0, &|| std::thread::sleep(std::time::Duration::from_millis(2)));
            device.Evict(&its).unwrap();
            let mut lost = count("into reach and out of it", 0, &|| {
                device.MakeResident(&its).unwrap();
                device.Evict(&its).unwrap();
            });
            device.MakeResident(&its).unwrap();
            let mut buffer: Option<ID3D12Resource> = None;
            let desc = D3D12_RESOURCE_DESC {
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
                ..committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, bytes as u64, D3D12_RESOURCE_FLAG_NONE).GetDesc()
            };
            device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).unwrap();
            let buffer = buffer.unwrap();
            let from = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 4096, D3D12_RESOURCE_FLAG_NONE);
            // Beside its bytes in the same line of a cache something may be lost, which is why `memory::shared` gives them lines of their own.
            for (word, counts) in [(1, 0), (7, 0), (8, 1)] {
                println!("{} bytes further on:", word * 8);
                lost += counts * count("eight bytes copied", word, &|| {
                    gpu.run(|l| (0..PAGES as u64).for_each(|p| l.CopyBufferRegion(&buffer, p << 12, &from, 0, 8)));
                });
                lost += counts * count("four bytes written by their address", word, &|| {
                    let write = |p: usize| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: buffer.GetGPUVirtualAddress() + (p << 12) as u64, Value: 0xFFFF_FFFF };
                    let all: Vec<_> = (0..PAGES).map(write).collect();
                    gpu.run(|l| l.WriteBufferImmediate(all.len() as u32, all.as_ptr(), None));
                });
            }
            assert_eq!(lost, 0);
        }
    }
}

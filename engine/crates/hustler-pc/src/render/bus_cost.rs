//! What it costs to bring bytes to a card and back, by the processor and by the card itself: a card behind a cable (an eGPU) is another thing than one
//! in a slot. A measurement, not a check: `cargo test --release -p hustler-pc bus_cost -- --ignored --nocapture`.
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;

use super::testgpu::{Gpu, committed};

const BYTES: usize = 64 << 20;
/// As the engine's buffers are on average.
const PIECE: usize = 224 << 10;

fn mapped(of: &ID3D12Resource) -> usize {
    let mut at = std::ptr::null_mut();
    // SAFETY: a buffer the processor reaches.
    unsafe { of.Map(0, None, Some(&mut at)) }.unwrap();
    at as usize
}

#[test]
#[ignore = "a measurement"]
fn what_the_way_to_the_card_costs() {
    let Some(gpu) = Gpu::get() else { return };
    let buffer = |heap| committed(&gpu.device, heap, BYTES as u64, D3D12_RESOURCE_FLAG_NONE);
    let from = vec![7u8; BYTES];
    let gib = |since: Instant, times: usize| (times * BYTES) as f64 / since.elapsed().as_secs_f64() / f64::from(1 << 30);
    for (name, heap) in [("the card's memory", D3D12_HEAP_TYPE_GPU_UPLOAD), ("the PC's", D3D12_HEAP_TYPE_UPLOAD)] {
        let into = buffer(heap);
        let to = mapped(&into);
        for threads in [1, 4, 8] {
            let began = Instant::now();
            let each = BYTES / threads;
            std::thread::scope(|s| {
                for t in 0..threads {
                    let from = &from[t * each..][..each];
                    s.spawn(move || {
                        for _ in 0..4 {
                            for (n, piece) in from.chunks(PIECE).enumerate() {
                                // SAFETY: inside the mapped buffer, and nobody else's part.
                                unsafe { std::ptr::copy_nonoverlapping(piece.as_ptr(), (to + t * each + n * PIECE) as *mut u8, piece.len()) };
                            }
                        }
                    });
                }
            });
            println!("the processor writes {name}, {threads} threads: {:.2} GiB/s", gib(began, 4));
        }
    }
    let (own, near, back) = (buffer(D3D12_HEAP_TYPE_DEFAULT), buffer(D3D12_HEAP_TYPE_UPLOAD), buffer(D3D12_HEAP_TYPE_READBACK));
    for (name, to, of) in [("fetches from the PC's memory", &own, &near), ("brings into it", &back, &own)] {
        gpu.run(|list| unsafe { list.CopyBufferRegion(to, 0, of, 0, BYTES as u64) });
        let began = Instant::now();
        gpu.run(|list| (0..4).for_each(|_| unsafe { list.CopyBufferRegion(to, 0, of, 0, BYTES as u64) }));
        println!("the card {name}: {:.2} GiB/s", gib(began, 4));
    }
    // As a frame has them: thousands of small pieces with gaps, or fewer large ones.
    for (pieces, bytes) in [(1, 64), (7600, 192), (7600, 1024), (1900, 768), (4300, 4096), (60, 256 << 10)] {
        let apart = (BYTES as u64 / pieces) & !255;
        let copy = |list: &ID3D12GraphicsCommandList7| (0..pieces).for_each(|n| unsafe { list.CopyBufferRegion(&own, n * apart, &near, n * apart, bytes) });
        gpu.run(|list| copy(list));
        let began = Instant::now();
        (0..8).for_each(|_| gpu.run(|list| copy(list)));
        println!("the card fetches {pieces} pieces of {bytes} bytes: {:.2} ms", began.elapsed().as_secs_f64() * 1000.0 / 8.0);
    }
}

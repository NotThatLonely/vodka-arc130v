//! What the panel says of the card's time: how long it takes to make a frame larger, and for the pictures between it and the one before
//! ("Panels" in docs/PC_RENDER.md). Only while the panel shows it.
//!
//! Two timestamps stand around the work. They are read when their place is used again, [`PLACES`] frames later; by then the card is through.
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;

use crate::d3d::err;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Work {
    Upscaling,
    Between,
}

const KINDS: usize = 2;
/// More than there are ever frames on their way.
const PLACES: usize = 8;
/// So much of the last frame is in what is shown: single frames would make it jump.
const SHARE: f32 = 0.1;

struct Times {
    heap: ID3D12QueryHeap,
    answers: ID3D12Resource,
    /// The answers, for the processor.
    seen: usize,
    /// Ticks of a millisecond.
    rate: f32,
    /// How many were taken of a kind.
    taken: Mutex<[usize; KINDS]>,
}

// SAFETY: D3D12's objects may be used from any thread; the address is of memory that stays mapped.
unsafe impl Send for Times {}
// SAFETY: as above.
unsafe impl Sync for Times {}

static TIMES: OnceLock<Option<Times>> = OnceLock::new();
/// Milliseconds of each kind, and the frame they were last taken in.
static SHOWN: [(AtomicU32, AtomicU64); KINDS] = [const { (AtomicU32::new(0), AtomicU64::new(0)) }; KINDS];

impl Times {
    fn new(device: &ID3D12Device) -> Result<Times, String> {
        let count = (KINDS * PLACES * 2) as u32;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let desc = super::space::buffer_desc(u64::from(count) * 8, D3D12_RESOURCE_FLAG_NONE);
        // SAFETY: plain creations; the descriptions live for the calls. The buffer stays mapped as long as it lives.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).map_err(err("a queue to ask"))?;
            let rate = queue.GetTimestampFrequency().map_err(err("the card's clock"))? as f32 / 1000.0;
            let mut marks: Option<ID3D12QueryHeap> = None;
            let of = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 };
            device.CreateQueryHeap(&of, &mut marks).map_err(err("timestamps"))?;
            let mut answers: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut answers)
                .map_err(err("room for timestamps"))?;
            let (heap, answers) = (marks.ok_or("no timestamps")?, answers.ok_or("no room for timestamps")?);
            let mut seen = std::ptr::null_mut();
            answers.Map(0, None, Some(&mut seen)).map_err(err("timestamps for the processor"))?;
            Ok(Times { heap, answers, seen: seen as usize, rate, taken: Mutex::default() })
        }
    }

    /// The timestamp in front of the work; its place.
    fn begin(&self, list: &ID3D12GraphicsCommandList7, work: Work) -> usize {
        let taken = {
            let mut all = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
            all[work as usize] += 1;
            all[work as usize] - 1
        };
        let place = (work as usize * PLACES + taken % PLACES) * 2;
        if taken >= PLACES {
            // SAFETY: two of the answers, which the card wrote frames ago.
            let [from, to] = [0, 1].map(|i| unsafe { ((self.seen as *const u64).add(place + i)).read_volatile() });
            tell(work, to.saturating_sub(from) as f32 / self.rate);
        }
        // SAFETY: an open list; a place of its own in the heap.
        unsafe { list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, place as u32) };
        place
    }

    /// The one behind it.
    fn end(&self, list: &ID3D12GraphicsCommandList7, place: usize) {
        // SAFETY: as above; the answers have a place for both.
        unsafe {
            list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, place as u32 + 1);
            list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, place as u32, 2, &self.answers, place as u64 * 8);
        }
    }
}

fn tell(work: Work, ms: f32) {
    let (shown, when) = &SHOWN[work as usize];
    let before = f32::from_bits(shown.load(Relaxed));
    // (A second without the work, or the first time: nothing of before counts.)
    let now = super::frames::so_far();
    let fresh = now.saturating_sub(when.swap(now, Relaxed)) > 30 || before == 0.0;
    shown.store(if fresh { ms } else { before + (ms - before) * SHARE }.to_bits(), Relaxed);
}

/// `work` begins in the list, if somebody looks at the time: what [`ends`] wants.
pub(super) fn begins(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, work: Work) -> Option<usize> {
    if !crate::panels::shows_all() {
        return None;
    }
    let times = TIMES.get_or_init(|| Times::new(device).inspect_err(|why| tracing::warn!("the panel is without the card's times: {why}")).ok());
    times.as_ref().map(|times| times.begin(list, work))
}

/// The work that began at this place is over.
pub(super) fn ends(list: &ID3D12GraphicsCommandList7, place: usize) {
    if let Some(Some(times)) = TIMES.get() {
        times.end(list, place);
    }
}

/// Milliseconds the card took for it in the last frames, if it was done in them.
pub(crate) fn ms(work: Work) -> Option<f32> {
    let (shown, when) = &SHOWN[work as usize];
    let ms = f32::from_bits(shown.load(Relaxed));
    (ms > 0.0 && super::frames::so_far().saturating_sub(when.load(Relaxed)) <= 30).then_some(ms)
}

#[cfg(test)]
mod tests {
    use super::super::testgpu::{Gpu, committed};
    use super::*;
    use windows::core::Interface;

    /// Each kind has its own time, from the first frame on whose answers the card has given.
    #[test]
    fn the_larger_work_takes_longer() {
        let Some(gpu) = Gpu::get() else { return };
        let times = Times::new(&gpu.device).expect("timestamps");
        let bytes = 32 << 20;
        let [from, to] = [(); 2].map(|()| committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_FLAG_NONE));
        for frame in 0..=PLACES {
            assert_eq!(ms(Work::Upscaling), None, "{frame}");
            gpu.run(|list| {
                let list: ID3D12GraphicsCommandList7 = list.cast().unwrap();
                for (work, bytes) in [(Work::Upscaling, bytes), (Work::Between, 256)] {
                    let place = times.begin(&list, work);
                    // SAFETY: buffers of this size; nobody else uses them.
                    unsafe { list.CopyBufferRegion(&to, 0, &from, 0, bytes) };
                    times.end(&list, place);
                }
            });
        }
        let [large, small] = [Work::Upscaling, Work::Between].map(|work| ms(work).unwrap_or(0.0));
        assert!(large > small && large < 1000.0, "{large} {small}");
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }
}

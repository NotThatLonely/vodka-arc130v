//! What the processor's chip draws, in watts: Windows' counters "Energy Meter", which a program may read without more rights.
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Weak};
use std::time::Duration;

use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows_sys::w;

/// The processor's cores, the graphics in the same chip, and all of the chip. None: nobody says it. (Names as Intel's have them; not tried on AMD's.)
pub(super) type Watts = [Option<f32>; 3];

/// Reads them while it lives, on a thread of its own: the first question takes Windows most of a second.
pub(super) struct Power(Arc<[AtomicU32; 3]>);

impl Power {
    pub(super) fn begin() -> Power {
        let read = Arc::new([const { AtomicU32::new(f32::NAN.to_bits()) }; 3]);
        let into = Arc::downgrade(&read);
        // (Without the thread there are no numbers.)
        let _ = std::thread::Builder::new().name("power".into()).spawn(move || watch(&into));
        Power(read)
    }

    pub(super) fn now(&self) -> Watts {
        self.0.each_ref().map(|n| Some(f32::from_bits(n.load(Relaxed))).filter(|n| n.is_finite()))
    }
}

/// Once a second, until nobody wants them any more.
fn watch(into: &Weak<[AtomicU32; 3]>) {
    let names = [w!(r"\Energy Meter(RAPL_Package0_PP0)\Power"), w!(r"\Energy Meter(RAPL_Package0_PP1)\Power"), w!(r"\Energy Meter(RAPL_Package0_PKG)\Power")];
    let mut query = std::ptr::null_mut();
    // SAFETY: a query of this thread's alone, closed at the end; names with an end, and room for each answer.
    unsafe {
        if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
            return;
        }
        let counters = names.map(|name| {
            let mut counter = std::ptr::null_mut();
            (PdhAddEnglishCounterW(query, name, 0, &mut counter) == 0).then_some(counter)
        });
        loop {
            let collected = PdhCollectQueryData(query) == 0;
            let Some(into) = into.upgrade() else { break };
            for (counter, to) in counters.iter().zip(into.iter()) {
                let mut is: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
                let known = collected && counter.is_some_and(|c| PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut is) == 0);
                // (Thousandths of a watt.)
                to.store(if known { is.Anonymous.doubleValue as f32 / 1000.0 } else { f32::NAN }.to_bits(), Relaxed);
            }
            drop(into);
            std::thread::sleep(Duration::from_secs(1));
        }
        PdhCloseQuery(query);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (A PC without the counters says nothing, and nothing goes wrong.)
    #[test]
    fn a_chip_draws_no_less_than_its_parts() {
        let power = Power::begin();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while power.now()[2].is_none() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        let [cores, graphics, all] = power.now();
        if let Some(all) = all {
            assert!((0.1..1000.0).contains(&all) && cores.unwrap_or(0.0) + graphics.unwrap_or(0.0) <= all + 1.0);
        }
    }
}

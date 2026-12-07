//! The clock: the TSC, with the local APIC timer in TSC-deadline mode.  The
//! TSC's frequency comes from CPUID leaf 0x15, or else from the PIT.

use crate::cpu::{rdtsc, wrmsr};
use crate::pio::{inb, outb};
use core::arch::x86_64::{__cpuid, CpuidResult};
use core::sync::atomic::{AtomicU64, Ordering};
use port::println;

/// The timer fires when the TSC reaches this.  0 disarms it.
const IA32_TSC_DEADLINE: u32 = 0x6e0;

/// The TSC's frequency, in Hz.
static FREQUENCY: AtomicU64 = AtomicU64::new(0);

/// A new deadline replaces the old.  0 would disarm, so it's written as 1.
static CLOCK: port::clock::Ops = port::clock::Ops {
    now: rdtsc,
    frequency: || FREQUENCY.load(Ordering::Relaxed),
    set_timer: |when| {
        // SAFETY: apic::init checked for the TSC-deadline timer.
        unsafe { wrmsr(IA32_TSC_DEADLINE, when.map_or(0, |w| w.max(1))) };
    },
};

/// Find the TSC's frequency, and register the clock.
pub fn init() {
    let (hz, how) = match cpuid_frequency() {
        Some(hz) => (hz, "cpuid"),
        None => (pit_frequency(), "the PIT"),
    };
    println!("clock: TSC at {}.{:06} MHz, from {how}", hz / 1_000_000, hz % 1_000_000);
    FREQUENCY.store(hz, Ordering::Relaxed);
    port::clock::init(&CLOCK);
}

/// Attach the timer interrupt, and start the HZ clock.
pub fn start() {
    crate::trap::attach(crate::apic::TIMER, port::timer::interrupt);
    port::timer::start();
}

/// The TSC's frequency from CPUID leaf 0x15: crystal Hz * numerator /
/// denominator.  None if any of them is 0.
fn cpuid_frequency() -> Option<u64> {
    if __cpuid(0).eax < 0x15 {
        return None;
    }
    let CpuidResult { eax: denominator, ebx: numerator, ecx: crystal_hz, .. } = __cpuid(0x15);
    if denominator == 0 || numerator == 0 || crystal_hz == 0 {
        return None;
    }
    Some(u64::from(crystal_hz) * u64::from(numerator) / u64::from(denominator))
}

/// The TSC's frequency, timed against a 50 ms countdown on PIT channel 2, as
/// Linux's pit_calibrate_tsc.  Needs interrupts masked.
fn pit_frequency() -> u64 {
    const PIT_HZ: u64 = 1_193_182;
    const MS: u64 = 50;
    const COUNT: u64 = PIT_HZ * MS / 1000;
    const _: () = assert!(COUNT <= 0xffff);
    const PORT_B: u16 = 0x61;
    const GATE2: u8 = 1 << 0;
    const SPEAKER: u8 = 1 << 1;
    const OUT2: u8 = 1 << 5;
    const PIT_CH2: u16 = 0x42;
    const PIT_MODE: u16 = 0x43;
    // Channel 2, low then high byte, mode 0, binary.
    const CH2_LOHI_MODE0: u8 = 0b1011_0000;

    // SAFETY: only port B and PIT channel 2, the speaker's, are touched.
    let ticks = unsafe {
        outb(PORT_B, (inb(PORT_B) & !SPEAKER) | GATE2);
        outb(PIT_MODE, CH2_LOHI_MODE0);
        outb(PIT_CH2, COUNT as u8);
        outb(PIT_CH2, (COUNT >> 8) as u8);
        let start = rdtsc();
        while inb(PORT_B) & OUT2 == 0 {
            core::hint::spin_loop();
        }
        rdtsc() - start
    };
    ticks * 1000 / MS
}

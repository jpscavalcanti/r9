//! The local APIC, in x2APIC mode (all MSRs, nothing to map), and the
//! IOAPIC.  See the SDM vol. 3A ch. 11 and the 82093AA datasheet.
//!
//! QEMU wires ISA IRQ n to IOAPIC pin n, except IRQ 0 (pin 2), so ACPI
//! isn't read yet.  Pin n interrupts on vector IRQBASE + n.  l.S masks the
//! 8259s.

use crate::cpu::{rdmsr, wrmsr};
use core::arch::x86_64::__cpuid;
use port::mcslock::{Lock, LockNode};
use port::mem::{PhysRange, VirtRange};
use port::println;

/// IOAPIC pin 0's vector.  0-31 are exceptions.
pub const IRQBASE: u8 = 32;

/// The local APIC timer's vector.
pub const TIMER: u8 = 0xf0;

/// The spurious vector.  It takes no EOI.
pub const SPURIOUS: u8 = 0xff;

// MSRs.
const IA32_APIC_BASE: u32 = 0x1b;
const APIC_BASE_EXTD: u64 = 1 << 10; // x2APIC mode
const APIC_BASE_EN: u64 = 1 << 11; // xAPIC global enable

// x2APIC registers (SDM vol. 3A, table 11-6).
const X2APIC_ID: u32 = 0x802;
const X2APIC_VERSION: u32 = 0x803;
const X2APIC_TPR: u32 = 0x808;
const X2APIC_EOI: u32 = 0x80b;
const X2APIC_SVR: u32 = 0x80f;
const X2APIC_ESR: u32 = 0x828;
const X2APIC_LVT_TIMER: u32 = 0x832;
const X2APIC_LVT_LINT0: u32 = 0x835;
const X2APIC_LVT_ERROR: u32 = 0x837;

const SVR_ENABLE: u64 = 1 << 8;
const LVT_MASKED: u64 = 1 << 16;
const LVT_TSC_DEADLINE: u64 = 0b10 << 17;

// CPUID.1:ECX bits.
const CPUID1_ECX_X2APIC: u32 = 1 << 21;
const CPUID1_ECX_TSC_DEADLINE: u32 = 1 << 24;

// IOAPIC registers, at the standard PC address.
const IOAPIC_PA: u64 = 0xfec0_0000;
const IOREGSEL: usize = 0x00;
const IOWIN: usize = 0x10;
const IOAPICVER: u32 = 0x01;
const IOREDTBL: u32 = 0x10;

// Redirection entry, low word.  Zeroes mean fixed, physical, active high and
// edge triggered: right for ISA.
const REDIR_MASKED: u32 = 1 << 16;

/// Taken with interrupts masked: IOREGSEL and IOWIN are a pair.
static IOAPIC: Lock<Option<IoApic>> = Lock::new("ioapic", None);

struct IoApic {
    regs: VirtRange,
    npins: u8,
}

impl IoApic {
    fn read(&self, reg: u32) -> u32 {
        let sel = (self.regs.start + IOREGSEL) as *mut u32;
        let win = (self.regs.start + IOWIN) as *mut u32;
        // SAFETY: regs maps the IOAPIC uncached.
        unsafe {
            sel.write_volatile(reg);
            win.read_volatile()
        }
    }

    fn write(&self, reg: u32, val: u32) {
        let sel = (self.regs.start + IOREGSEL) as *mut u32;
        let win = (self.regs.start + IOWIN) as *mut u32;
        // SAFETY: as in read.
        unsafe {
            sel.write_volatile(reg);
            win.write_volatile(val);
        }
    }

    /// Set the low word of `pin`'s redirection entry.
    fn redirect(&self, pin: u8, low: u32) {
        self.write(IOREDTBL + 2 * u32::from(pin), low);
    }
}

/// Put the local APIC in x2APIC mode, all masked but the TSC-deadline timer
/// (disarmed), then set up the IOAPIC.  Panics without x2APIC or
/// TSC-deadline.
pub fn init() {
    let ecx = __cpuid(1).ecx;
    assert!(ecx & CPUID1_ECX_X2APIC != 0, "apic: the CPU has no x2APIC");
    assert!(ecx & CPUID1_ECX_TSC_DEADLINE != 0, "apic: the CPU has no TSC-deadline timer");

    // SAFETY: CPUID says these MSRs exist.  EN must be set before EXTD
    // (11.12.5).
    let id = unsafe {
        let base = rdmsr(IA32_APIC_BASE) | APIC_BASE_EN;
        wrmsr(IA32_APIC_BASE, base);
        wrmsr(IA32_APIC_BASE, base | APIC_BASE_EXTD);

        wrmsr(X2APIC_TPR, 0);
        wrmsr(X2APIC_LVT_LINT0, LVT_MASKED);
        wrmsr(X2APIC_LVT_ERROR, LVT_MASKED);
        wrmsr(X2APIC_ESR, 0);
        wrmsr(X2APIC_LVT_TIMER, LVT_TSC_DEADLINE | u64::from(TIMER));
        // Order the LVT write before any IA32_TSC_DEADLINE write (11.5.4.1).
        core::arch::asm!("mfence", options(nostack, preserves_flags));
        wrmsr(X2APIC_SVR, SVR_ENABLE | u64::from(SPURIOUS));
        rdmsr(X2APIC_ID) as u32
    };
    // SAFETY: as above.
    let version = unsafe { rdmsr(X2APIC_VERSION) } & 0xff;
    println!("apic: x2APIC id {id}, version {version:#x}");

    init_ioapic(id);
}

/// Map the IOAPIC and route every pin to this CPU, masked.
fn init_ioapic(apic_id: u32) {
    let dest = u8::try_from(apic_id).expect("apic: the IOAPIC can't reach an APIC id over 255");
    let regs = crate::vm::map_device_register(PhysRange::with_len(IOAPIC_PA, 0x20));
    let mut io = IoApic { regs, npins: 0 };
    io.npins = (((io.read(IOAPICVER) >> 16) & 0xff) + 1) as u8;
    for pin in 0..io.npins {
        io.write(IOREDTBL + 2 * u32::from(pin) + 1, u32::from(dest) << 24);
        io.redirect(pin, REDIR_MASKED | u32::from(IRQBASE + pin));
    }
    println!("ioapic: {} pins", io.npins);
    let node = LockNode::new();
    *IOAPIC.ilock(&node) = Some(io);
}

/// The IOAPIC pin for `vector`, if any.
fn pin(vector: u8, npins: u8) -> Option<u8> {
    vector.checked_sub(IRQBASE).filter(|&p| p < npins)
}

/// Unmask `vector`'s IOAPIC pin, if it has one.  The local APIC's vectors
/// are already unmasked.
pub fn enable(vector: u8) {
    set_masked(vector, false);
}

/// Mask `vector`'s IOAPIC pin, if it has one.
pub fn disable(vector: u8) {
    set_masked(vector, true);
}

fn set_masked(vector: u8, masked: bool) {
    let node = LockNode::new();
    let io = IOAPIC.ilock(&node);
    let io = io.as_ref().expect("apic: used before init");
    if let Some(pin) = pin(vector, io.npins) {
        let mask = if masked { REDIR_MASKED } else { 0 };
        io.redirect(pin, mask | u32::from(vector));
    }
}

/// ISA IRQ `irq`'s vector.
pub const fn isa_vector(irq: u8) -> u8 {
    let pin = if irq == 0 { 2 } else { irq };
    IRQBASE + pin
}

/// End the current interrupt.
pub fn eoi() {
    // SAFETY: init put the APIC in x2APIC mode, where this MSR is EOI.
    unsafe { wrmsr(X2APIC_EOI, 0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pins_have_vectors_from_irqbase() {
        assert_eq!(pin(isa_vector(0), 24), Some(2));
        assert_eq!(pin(isa_vector(1), 24), Some(1));
        assert_eq!(pin(isa_vector(4), 24), Some(4));
        assert_eq!(pin(IRQBASE - 1, 24), None);
        assert_eq!(pin(IRQBASE + 24, 24), None);
        assert_eq!(pin(TIMER, 24), None);
    }
}

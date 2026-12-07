#![cfg_attr(not(test), feature(alloc_error_handler))]
#![feature(fn_align)]
#![feature(sync_unsafe_cell)]
#![cfg_attr(not(any(test)), no_std)]
#![cfg_attr(not(test), no_main)]
#![allow(clippy::upper_case_acronyms)]
#![forbid(unsafe_op_in_unsafe_fn)]

mod allocator;
mod apic;
mod clock;
mod console;
mod cpu;
mod dat;
mod kmap;
mod kstack;
mod multiboot;
mod node0;
mod pio;
mod swtch;
mod syscall;
mod trap;
mod uart16550;
mod vm;
mod vsvm;

extern crate alloc;

use alloc::vec::Vec;
use core::cell::SyncUnsafeCell;
use port::mem::{PhysAddr, PhysRange};
use port::println;
use swtch::{Label, swtch};

#[cfg(not(test))]
core::arch::global_asm!(include_str!("l.S"), options(att_syntax));

/// The first 2MiB: BIOS data, the boot stack, the AP startup page, and CPU
/// 0's Mach.
const LOWMEM: PhysRange = PhysRange::with_end(0, 2 << 20);

/// The page allocator's limit.  RAM above it is ignored.
const MAXMEM: PhysAddr = PhysAddr::new(4 << 30);

#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn main9(mach: &mut dat::Mach, mbinfo: u64) -> ! {
    unsafe {
        vsvm::init(mach);
    }
    syscall::init();
    trap::init();
    console::init();
    println!();
    println!("r9 from the Internet");

    init_memory(&multiboot::Info::new(mbinfo));
    apic::init();
    clock::init();

    // Unlike the Mach's stack, a kernel stack has a guard.
    on_kernel_stack(main9_rest);
}

extern "C" fn main9_rest() -> ! {
    clock::start();
    console::start();
    test_ticks();
    println!("Type at the serial console: it's echoed.");
    loop {
        idle();
    }
}

/// Free the available RAM below MAXMEM, except LOWMEM, the kernel, and the
/// multiboot data.
fn init_memory(info: &multiboot::Info) {
    let regions: Vec<multiboot::Region> =
        info.memory_map().expect("no multiboot memory map").collect();
    println!("Memory map:");
    for r in &regions {
        let what = if r.available() { "available" } else { "reserved" };
        println!("  {} {what} ({})", r.range, r.kind);
    }

    // Needn't be page aligned: only whole free pages are freed.
    let mut used = info.used();
    used.extend([LOWMEM, vm::total_kernel_physrange()]);
    used.sort_by_key(|r| r.start);

    let free = regions
        .iter()
        .filter(|r| r.available() && r.range.start < MAXMEM)
        .map(|r| PhysRange::new(r.range.start, r.range.end.min(MAXMEM)))
        .flat_map(|r| port::pagealloc::without(r, used.iter().copied()));
    if let Err(err) = port::pagealloc::init_page_allocator_ranges(free) {
        panic!("couldn't free the available memory: {err:?}");
    }
    let (used, total) = port::pagealloc::usage_bytes();
    println!("Memory: {} MiB free of {} MiB", (total - used) >> 20, total >> 20);
}

/// Time 100 HZ ticks against the TSC.  Takes a second.
fn test_ticks() {
    let hz = port::clock::frequency().expect("no clock");
    let start = port::timer::ticks();
    while port::timer::ticks() == start {
        idle();
    }
    let (t0, first) = (cpu::rdtsc(), port::timer::ticks());
    while port::timer::ticks() < first + port::timer::HZ {
        idle();
    }
    let ms = (cpu::rdtsc() - t0) * 1000 / hz;
    println!("clock: {} ticks in {ms} ms", port::timer::HZ);
}

/// Wait for an interrupt.  STI's one-instruction delay means none can slip
/// in before HLT.
fn idle() {
    // SAFETY: interrupts are masked again before returning.
    unsafe { core::arch::asm!("sti; hlt; cli", options(nostack)) };
}

/// Run `f` on a new kernel stack, for good.
fn on_kernel_stack(f: extern "C" fn() -> !) -> ! {
    static BOOT: SyncUnsafeCell<Label> = SyncUnsafeCell::new(Label::new());
    static NEXT: SyncUnsafeCell<Label> = SyncUnsafeCell::new(Label::new());
    let stack = kstack::alloc().expect("couldn't allocate main9's kernel stack");
    // swtch's RET pops pc, leaving %rsp 8 below 16-byte aligned, as a call.
    // SAFETY: NEXT runs on an unused stack, and BOOT is only written.
    unsafe {
        let next = &mut *NEXT.get();
        next.pc = f as usize as u64;
        next.sp = (stack.top() - 16) as u64;
        swtch(&mut *BOOT.get(), next);
    }
    unreachable!("the boot context was resumed")
}

mod runtime;

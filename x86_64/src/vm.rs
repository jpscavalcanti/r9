//! The kernel's page tables, edited through the recursive window, PML4
//! entry 508.
//!
//! init0 builds every kernel-half page table up front, so only leaf entries
//! change later, and a user page table can copy PML4 entries 256-511.  That
//! only works with one CPU: 509 and 510 are per-CPU.
//!
//! As with a self-mapped PML4, the leaf entry for indices (a, b, c, d) is
//! entry d of the page at (508, a, b, c).  But the window has its own
//! tables, unaffected by the user's, that reach only these regions' page
//! tables, each 2MiB:
//! - kmap: the end of PML4 entry 509, per CPU (Mach::mpml1).
//! - kernel stacks: entry 510 of KZERO's page directory.
//! - devices: entry 511 of KZERO's page directory.

use core::sync::atomic::{AtomicUsize, Ordering, compiler_fence};
use port::mem::{PAGE_SIZE_4K, PhysAddr, PhysRange, VirtRange};

/// Page table entry bits (SDM vol. 3A, 5.5).
pub mod pte {
    pub const P: u64 = 1 << 0; // Present
    pub const RW: u64 = 1 << 1; // Writable
    pub const PWT: u64 = 1 << 3; // Write-through
    pub const PCD: u64 = 1 << 4; // Cache disable
    pub const PS: u64 = 1 << 7; // 2MiB page, in a page directory
    pub const NX: u64 = 1 << 63; // No-execute (l.S sets EFER.NXE)
    /// The address of a page or page table.
    pub const ADDR: u64 = 0x000f_ffff_ffff_f000;
}

/// Where the kernel is linked.  Must match kernel.ld.
pub const KZERO: usize = 0xffff_ffff_8000_0000;

/// The kernel image in physical memory: text through BSS.
pub fn total_kernel_physrange() -> PhysRange {
    #[cfg(not(test))]
    {
        unsafe extern "C" {
            static text: [u8; 0];
            static end: [u8; 0];
        }
        // SAFETY: linker symbols; only their addresses are used.
        let (start, stop) = unsafe { (text.as_ptr().addr(), end.as_ptr().addr()) };
        PhysRange::with_end((start - KZERO) as u64, (stop - KZERO) as u64)
    }
    #[cfg(test)]
    PhysRange::with_end(0, 0)
}

/// The address with these page table indices, sign-extended.
const fn va(l4: usize, l3: usize, l2: usize, l1: usize) -> usize {
    let va = l4 << 39 | l3 << 30 | l2 << 21 | l1 << 12;
    if va & (1 << 47) != 0 { va | 0xffff_0000_0000_0000 } else { va }
}

/// PML4 entries.
pub const RECURSIVE_PML4E: usize = 508;
pub const MAPPING_PML4E: usize = 509;
pub const CPU_PML4E: usize = 510;
pub const KERNEL_PML4E: usize = 511;

/// The recursive window's base.
const RECBASE: usize = va(RECURSIVE_PML4E, 0, 0, 0);

const REGION_SIZE: usize = 2 << 20;

/// The kmap region's base.
pub const KMAPBASE: usize = va(MAPPING_PML4E, 511, 511, 0);

/// Pages one CPU can have kmapped at once.
pub const KMAPSLOTS: usize = 16;

/// The entries of KZERO's page directory for the kernel stack and device
/// page tables.
pub const KSTACK_PDE: usize = 510;
pub const DEVICE_PDE: usize = 511;

/// The kernel stack region's base.  Each slot is a KSTACKSIZE guard, then a
/// KSTACKSIZE stack.
pub const KSTACKBASE: usize = va(KERNEL_PML4E, 510, KSTACK_PDE, 0);

/// Size of a kernel stack.
pub const KSTACKSIZE: usize = 32 * 1024;

/// Number of kernel stacks.
pub const KSTACKSLOTS: usize = REGION_SIZE / (2 * KSTACKSIZE);

/// The device region's base.  Mapped uncached.
pub const DEVBASE: usize = va(KERNEL_PML4E, 510, DEVICE_PDE, 0);

const _: () = assert!(KZERO == va(KERNEL_PML4E, 510, 0, 0));
const _: () = assert!(crate::dat::KCPUZERO == va(CPU_PML4E, 0, 0, 0));
const _: () = assert!(KMAPSLOTS * PAGE_SIZE_4K <= REGION_SIZE);
const _: () = assert!(KSTACKSIZE.is_multiple_of(PAGE_SIZE_4K));

/// Whether `va` is in a region the window reaches.
const fn in_region(va: usize) -> bool {
    const fn in_one(va: usize, base: usize) -> bool {
        va >= base && va < base + REGION_SIZE
    }
    in_one(va, KMAPBASE) || in_one(va, KSTACKBASE) || in_one(va, DEVBASE)
}

/// Where the window maps `va`'s leaf entry.  Only valid in a region.
const fn pte_va(va: usize) -> usize {
    RECBASE + ((va >> 9) & ((1 << 39) - 8))
}

fn kernel_pte(va: usize) -> *mut u64 {
    assert!(in_region(va), "vm: {va:#x} isn't in a region with a page table");
    assert!(va.is_multiple_of(PAGE_SIZE_4K), "vm: {va:#x} isn't page aligned");
    pte_va(va) as *mut u64
}

/// Map the 4KiB page at `va` to `pa`, kernel-only, plus `flags`.
///
/// # Safety
///
/// `va` must be unmapped, and the caller's.
pub unsafe fn map_kernel_page(va: usize, pa: PhysAddr, flags: u64) {
    let pte = kernel_pte(va);
    // SAFETY: pte is in a table init0 wired into the window.
    unsafe {
        assert!(pte.read_volatile() & pte::P == 0, "vm: {va:#x} is already mapped");
        pte.write_volatile((pa.addr() & pte::ADDR) | flags | pte::P);
    }
    // Non-present entries aren't cached, so there's nothing to invalidate.
    // Just keep the compiler from moving accesses above the write.
    compiler_fence(Ordering::SeqCst);
}

/// Unmap the 4KiB page at `va`, and return its physical address.
///
/// # Safety
///
/// `va` must be mapped, and unused.
pub unsafe fn unmap_kernel_page(va: usize) -> PhysAddr {
    let pte = kernel_pte(va);
    // SAFETY: as in map_kernel_page.
    let entry = unsafe { pte.read_volatile() };
    assert!(entry & pte::P != 0, "vm: {va:#x} isn't mapped");
    // SAFETY: as above, and the caller's guarantee.
    unsafe { pte.write_volatile(0) };
    invalidate_va(va);
    PhysAddr::new(entry & pte::ADDR)
}

/// Invalidate `va` in this CPU's TLB only.
fn invalidate_va(va: usize) {
    #[cfg(not(test))]
    // SAFETY: it only costs a later page walk.
    unsafe {
        core::arch::asm!("invlpg ({})", in(reg) va, options(att_syntax, nostack));
    }
    #[cfg(test)]
    let _ = va;
}

/// The device region's next free address.  Named as aarch64's.
#[expect(non_upper_case_globals)]
static next_free_device_page_va: AtomicUsize = AtomicUsize::new(DEVBASE);

/// Map a device's `range` uncached, for good.  Panics if the region is full.
pub fn map_device_register(range: PhysRange) -> VirtRange {
    let pages = range.round(PAGE_SIZE_4K);
    let base = next_free_device_page_va.fetch_add(pages.size(), Ordering::Relaxed);
    assert!(base + pages.size() <= DEVBASE + REGION_SIZE, "vm: device region full mapping {range}");
    for (i, pa) in pages.step_by_rounded(PAGE_SIZE_4K).enumerate() {
        // SAFETY: just claimed, so unmapped.  PCD|PWT is uncached with the
        // default PAT.
        unsafe {
            map_kernel_page(base + i * PAGE_SIZE_4K, pa, pte::RW | pte::NX | pte::PCD | pte::PWT)
        };
    }
    let offset = (range.start.addr() - pages.start.addr()) as usize;
    VirtRange::with_len(base + offset, range.size())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_are_where_node0_puts_their_tables() {
        assert_eq!(KMAPBASE, 0xffff_feff_ffe0_0000);
        assert_eq!(KSTACKBASE, 0xffff_ffff_bfc0_0000);
        assert_eq!(DEVBASE, 0xffff_ffff_bfe0_0000);
        assert_eq!(KSTACKSLOTS, 32);
    }

    #[test]
    fn leaf_entries_are_in_the_window() {
        // The kmap page table is at (508, 509, 511, 511).
        assert_eq!(pte_va(KMAPBASE), va(508, 509, 511, 511));
        assert_eq!(pte_va(KMAPBASE + 3 * PAGE_SIZE_4K), va(508, 509, 511, 511) + 3 * 8);
        // The kernel stack and device ones are at (508, 511, 510, pde).
        assert_eq!(pte_va(KSTACKBASE), va(508, 511, 510, KSTACK_PDE));
        assert_eq!(pte_va(DEVBASE + 0x1000), va(508, 511, 510, DEVICE_PDE) + 8);
    }

    #[test]
    fn only_the_regions_have_tables() {
        assert!(in_region(KMAPBASE));
        assert!(in_region(KSTACKBASE + REGION_SIZE - 1));
        assert!(in_region(DEVBASE));
        assert!(!in_region(KZERO));
        assert!(!in_region(DEVBASE + REGION_SIZE));
    }
}

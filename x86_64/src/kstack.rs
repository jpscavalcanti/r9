//! Kernel stacks, each above an unmapped guard (see vm.rs).  An overflow
//! faults on the guard, and becomes a double fault, which has its own stack.

use crate::vm::{KSTACKBASE, KSTACKSIZE, KSTACKSLOTS, map_kernel_page, pte, unmap_kernel_page};
use core::sync::atomic::{AtomicBool, Ordering};
use port::mem::PAGE_SIZE_4K;
use port::pagealloc::{PageAllocError, allocate_physpage, free_physpage};

/// Slots in use.  A claim (Acquire) pairs with the last owner's release
/// (Release).
static INUSE: [AtomicBool; KSTACKSLOTS] = [const { AtomicBool::new(false) }; KSTACKSLOTS];

const PAGES: usize = KSTACKSIZE / PAGE_SIZE_4K;

/// A kernel stack.  Not freed on drop: a suspended context may be on it.
pub struct KStack {
    slot: usize,
}

impl KStack {
    /// The stack's lowest address.  The guard is below it.
    fn base(&self) -> usize {
        slot_base(self.slot)
    }

    /// The top of the stack, 16-byte aligned.
    pub fn top(&self) -> usize {
        self.base() + KSTACKSIZE
    }
}

/// The lowest address of `slot`'s stack.
fn slot_base(slot: usize) -> usize {
    KSTACKBASE + slot * 2 * KSTACKSIZE + KSTACKSIZE
}

/// Claim a free slot.
fn claim_slot() -> Option<usize> {
    INUSE
        .iter()
        .position(|s| s.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok())
}

/// Allocate a zeroed kernel stack.
pub fn alloc() -> Result<KStack, PageAllocError> {
    let stack = KStack { slot: claim_slot().ok_or(PageAllocError::OutOfSpace)? };
    for i in 0..PAGES {
        let pa = match allocate_physpage() {
            Ok(pa) => pa,
            Err(err) => {
                // SAFETY: the first i pages are mapped, and unused.
                unsafe { unmap_and_free(&stack, i) };
                INUSE[stack.slot].store(false, Ordering::Release);
                return Err(err);
            }
        };
        // SAFETY: the slot was free, so its pages are unmapped.
        unsafe { map_kernel_page(stack.base() + i * PAGE_SIZE_4K, pa, pte::RW | pte::NX) };
    }
    // Zero through the new mapping: kmap would cost an invlpg per page.
    // SAFETY: just mapped read-write, and unused.
    unsafe { core::ptr::write_bytes(stack.base() as *mut u8, 0, KSTACKSIZE) };
    Ok(stack)
}

/// Free `stack`.
///
/// # Safety
///
/// Nothing may run on the stack, now or later.
#[expect(dead_code)] // Processes free their stacks.
pub unsafe fn free(stack: KStack) {
    // SAFETY: the caller's guarantee.
    unsafe { unmap_and_free(&stack, PAGES) };
    INUSE[stack.slot].store(false, Ordering::Release);
}

/// Unmap and free the first `n` pages of `stack`.
///
/// # Safety
///
/// They must be mapped, and unused.
unsafe fn unmap_and_free(stack: &KStack, n: usize) {
    for i in 0..n {
        // SAFETY: the caller's guarantee.
        let pa = unsafe { unmap_kernel_page(stack.base() + i * PAGE_SIZE_4K) };
        free_physpage(pa).expect("kstack: couldn't free a stack page");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_fit_the_region_and_are_guarded() {
        for slot in 0..KSTACKSLOTS {
            let base = slot_base(slot);
            let slot_start = KSTACKBASE + slot * 2 * KSTACKSIZE;
            // Guard in the lower half, stack in the upper.
            assert_eq!(base - slot_start, KSTACKSIZE);
            let top = KStack { slot }.top();
            assert!(top.is_multiple_of(16));
            assert!(top <= KSTACKBASE + (2 << 20));
        }
    }

    #[test]
    fn claims_run_out_after_every_slot() {
        let slots: Vec<usize> = (0..KSTACKSLOTS).map(|_| claim_slot().unwrap()).collect();
        assert_eq!(slots, (0..KSTACKSLOTS).collect::<Vec<_>>());
        assert_eq!(claim_slot(), None);
        for slot in slots {
            INUSE[slot].store(false, Ordering::Release);
        }
    }
}

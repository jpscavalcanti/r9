//! The kernel's physical page allocator, shared by every architecture.
//!
//! The page allocator is constructed and finalised in a number of phases:
//! 1. `PAGE_ALLOC` starts as a fixed size allocator with every page marked as
//!    in use, so nothing can be allocated before the memory map is known.
//! 2. `init_page_allocator` marks the DTB's first memory region as free,
//!    except for the ranges already in use (the kernel image, the DTB, the
//!    early page tables).  `init_page_allocator_ranges` takes a list of free
//!    ranges instead, such as a multiboot memory map.

use crate::bitmapalloc::BitmapPageAlloc;
use crate::fdt::DeviceTree;
use crate::irq;
use crate::mcslock::{Lock, LockGuard, LockNode};
use crate::mem::{PAGE_SIZE_4K, PhysAddr, PhysRange};

#[cfg(not(test))]
use crate::println;

/// General page allocation errors.  Not specific to any particular implementation, and also includes higher-level errors.
#[derive(Debug, PartialEq)]
pub enum PageAllocError {
    OutOfBounds,
    MisalignedAddr,
    OutOfSpace,
    NotAllocated,
    UnableToMap,
}

/// Set up bitmap page allocator assuming everything is allocated.
static PAGE_ALLOC: Lock<BitmapPageAlloc<32, PAGE_SIZE_4K>> = Lock::new(
    "page_alloc",
    const { BitmapPageAlloc::<32, PAGE_SIZE_4K>::new_all_allocated(PAGE_SIZE_4K) },
);

/// Take PAGE_ALLOC.  Its lock doesn't mask IRQs, so an interrupt handler that
/// took it while the code it interrupted held it would deadlock: handlers
/// mustn't allocate pages.
fn page_alloc(node: &LockNode) -> LockGuard<'_, BitmapPageAlloc<32, PAGE_SIZE_4K>> {
    assert!(!irq::in_interrupt(), "page allocation in interrupt context");
    PAGE_ALLOC.lock(node)
}

/// Free the DTB's first memory region, except for `used_ranges`, which must be
/// sorted.
pub fn init_page_allocator(
    dt: &DeviceTree,
    used_ranges: impl Iterator<Item = PhysRange>,
) -> Result<(), PageAllocError> {
    let Some(available_mem) = dt
        .find_device_type("memory")
        .flat_map(|memory| dt.property_translated_reg_iter(memory).flat_map(|r| r.regblock()))
        .map(|memory| PhysRange::from(&memory))
        .next()
    else {
        panic!("error:pagealloc:free_unused_ranges: can't get memory from dtb\n");
    };

    init_page_allocator_ranges(without(available_mem, used_ranges))
}

/// Free the whole pages in each of `free`, in any order.  The highest end is
/// the end of memory.
pub fn init_page_allocator_ranges(
    free: impl Iterator<Item = PhysRange>,
) -> Result<(), PageAllocError> {
    let node = LockNode::new();
    let mut lock = page_alloc(&node);
    let page_alloc = &mut *lock;

    page_alloc.free_ranges(free.map(whole_pages).filter(|r| r.start < r.end))
}

/// `range`, shrunk to whole pages.
fn whole_pages(range: PhysRange) -> PhysRange {
    let page = PAGE_SIZE_4K as u64;
    PhysRange::new(range.start.round_up2(page), range.end.round_down2(page))
}

/// The parts of `available` outside every `used` range.  `used` must be
/// sorted by start; its ranges may overlap.
pub fn without(
    available: PhysRange,
    mut used: impl Iterator<Item = PhysRange>,
) -> impl Iterator<Item = PhysRange> {
    let mut next_start = available.start;
    let mut done = false;
    core::iter::from_fn(move || {
        if done {
            return None;
        }
        for range in used.by_ref() {
            let gap = PhysRange::new(next_start, range.start.min(available.end));
            next_start = next_start.max(range.end);
            if gap.start < gap.end {
                return Some(gap);
            }
        }
        done = true;
        (next_start < available.end).then(|| PhysRange::new(next_start, available.end))
    })
}

/// Try to allocate a physical page.  Note that this is NOT mapped.
pub fn allocate_physpage() -> Result<PhysAddr, PageAllocError> {
    let node = LockNode::new();
    let mut lock = page_alloc(&node);
    let page_alloc = &mut *lock;

    match page_alloc.allocate() {
        Ok(page_pa) => {
            //println!("pagealloc:allocate_physpage pa:{:?}", page_pa);
            Ok(page_pa)
        }
        Err(err) => {
            println!("error:pagealloc:allocate_physpage:failed to allocate: {:?}", err);
            Err(err)
        }
    }
}

/// Free a physical page from allocate_physpage.  Nothing may still map it.
pub fn free_physpage(pa: PhysAddr) -> Result<(), PageAllocError> {
    let node = LockNode::new();
    let mut lock = page_alloc(&node);
    let page_alloc = &mut *lock;

    page_alloc.deallocate(pa).inspect_err(|err| {
        println!("error:pagealloc:free_physpage:failed to free {pa:?}: {err:?}");
    })
}

/// Return a tuple of (bytes used, total bytes available) based on the page allocator.
pub fn usage_bytes() -> (usize, usize) {
    let node = LockNode::new();
    let mut lock = page_alloc(&node);
    let page_alloc = &mut *lock;
    page_alloc.usage_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(v: &[(u64, u64)]) -> Vec<PhysRange> {
        v.iter().map(|&(s, e)| PhysRange::with_end(s, e)).collect()
    }

    fn without_v(available: (u64, u64), used: &[(u64, u64)]) -> Vec<PhysRange> {
        let available = PhysRange::with_end(available.0, available.1);
        without(available, ranges(used).into_iter()).collect()
    }

    #[test]
    fn without_nothing_used_is_everything() {
        assert_eq!(without_v((0x1000, 0x9000), &[]), ranges(&[(0x1000, 0x9000)]));
    }

    #[test]
    fn without_leaves_the_gaps() {
        let used = [(0x0, 0x2000), (0x4000, 0x5000), (0x8000, 0xa000)];
        assert_eq!(
            without_v((0x1000, 0x9000), &used),
            ranges(&[(0x2000, 0x4000), (0x5000, 0x8000)])
        );
    }

    #[test]
    fn without_handles_overlapping_and_outside_ranges() {
        let used = [(0x2000, 0x4000), (0x3000, 0x5000), (0x3000, 0x3800), (0xa000, 0xb000)];
        assert_eq!(
            without_v((0x1000, 0x9000), &used),
            ranges(&[(0x1000, 0x2000), (0x5000, 0x9000)])
        );
        assert_eq!(without_v((0x1000, 0x9000), &[(0x0, 0x10000)]), []);
    }

    #[test]
    fn whole_pages_round_inwards() {
        let r = whole_pages(PhysRange::with_end(0x9fc00, 0x10_0000));
        assert_eq!(r, PhysRange::with_end(0xa0000, 0x10_0000));
        let r = whole_pages(PhysRange::with_end(0x0, 0x9fc00));
        assert_eq!(r, PhysRange::with_end(0x0, 0x9f000));
    }

    #[test]
    #[should_panic(expected = "page allocation in interrupt context")]
    fn allocating_in_interrupt_context_panics() {
        irq::init(&irq::tests::FAKE);
        irq::enter_interrupt();
        let _ = allocate_physpage();
    }
}

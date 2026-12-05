//! Temporary mappings of physical pages, as Plan 9's kmap.  There's no
//! direct map of RAM, so pages the kernel doesn't map are reached this way.
//! Each CPU has its own KMAPSLOTS slots, in its mapping region.  Not for
//! interrupt handlers: one could take a slot the interrupted code is about
//! to claim.

use crate::dat::{MAXMACH, machno};
use crate::vm::{KMAPBASE, KMAPSLOTS, map_kernel_page, pte, unmap_kernel_page};
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, Ordering};
use port::mem::{PAGE_SIZE_4K, PhysAddr};

/// Each CPU's slots in use.  A claim (Acquire) pairs with the last owner's
/// release (Release), so it never sees the old mapping.
static INUSE: [[AtomicBool; KMAPSLOTS]; MAXMACH] =
    [const { [const { AtomicBool::new(false) }; KMAPSLOTS] }; MAXMACH];

/// A kmapped page, unmapped on drop.  Not Send: it's this CPU's.
pub struct KMap {
    machno: usize,
    slot: usize,
    _not_send: PhantomData<*const ()>,
}

impl KMap {
    /// The mapped page's address.
    pub fn va(&self) -> usize {
        slot_va(self.slot)
    }
}

impl Drop for KMap {
    fn drop(&mut self) {
        // SAFETY: this KMap owns the slot and its mapping.
        unsafe { unmap_kernel_page(self.va()) };
        INUSE[self.machno][self.slot].store(false, Ordering::Release);
    }
}

/// Map the page at `pa` into a free slot.  Panics if none is free.  `pa` must
/// be RAM: the mapping is cacheable, so use vm::map_device_register for devices.
pub fn kmap(pa: PhysAddr) -> KMap {
    assert!(!port::irq::in_interrupt(), "kmap in interrupt context");
    let machno = machno();
    let slot = INUSE[machno]
        .iter()
        .position(|s| s.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok())
        .expect("kmap: all slots in use");
    let k = KMap { machno, slot, _not_send: PhantomData };

    // SAFETY: the slot was free, so its entry isn't present.
    unsafe { map_kernel_page(k.va(), pa.round_down2(PAGE_SIZE_4K as u64), pte::RW | pte::NX) };
    k
}

fn slot_va(slot: usize) -> usize {
    KMAPBASE + slot * PAGE_SIZE_4K
}

/// Copy the RAM at `pa` into `buf`, a page at a time.
pub fn read_phys(pa: PhysAddr, buf: &mut [u8]) {
    let mut done = 0;
    while done < buf.len() {
        let at = pa + done as u64;
        let offset = (at.addr() % PAGE_SIZE_4K as u64) as usize;
        let n = (PAGE_SIZE_4K - offset).min(buf.len() - done);
        let k = kmap(at);
        let src = (k.va() + offset) as *const u8;
        // SAFETY: the mapped page holds the n bytes from offset.
        unsafe { core::ptr::copy_nonoverlapping(src, buf[done..].as_mut_ptr(), n) };
        done += n;
    }
}

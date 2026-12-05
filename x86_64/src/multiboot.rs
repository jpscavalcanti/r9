//! The multiboot 1 information (spec 0.6.96, 3.3), whose physical address
//! the loader passes in %ebx.  It isn't mapped, so it's read through kmap.

use crate::kmap::read_phys;
use alloc::vec::Vec;
use port::mem::{PhysAddr, PhysRange};
use zerocopy::{FromBytes, IntoBytes};

// Flags saying which fields are valid.
const FLAG_CMDLINE: u32 = 1 << 2;
const FLAG_MODS: u32 = 1 << 3;
const FLAG_MMAP: u32 = 1 << 6;

/// The whole info's size, through the framebuffer fields.
const INFO_SIZE: usize = 116;

/// The longest command line looked for.
const CMDLINE_MAX: usize = 4096;

/// The memory map type of free RAM.
const AVAILABLE: u32 = 1;

/// The info, through the memory map fields.
#[derive(FromBytes, IntoBytes)]
#[repr(C)]
struct RawInfo {
    flags: u32,
    _mem_lower: u32,
    _mem_upper: u32,
    _boot_device: u32,
    cmdline: u32,
    mods_count: u32,
    mods_addr: u32,
    _syms: [u32; 4],
    mmap_length: u32,
    mmap_addr: u32,
}

/// A memory map entry.  `size` doesn't count itself.
#[derive(FromBytes, IntoBytes)]
#[repr(C, packed)]
struct MmapEntry {
    size: u32,
    base_addr: u64,
    length: u64,
    kind: u32,
}

/// A module list entry.  `string`, if not 0, is its command line.
#[derive(FromBytes, IntoBytes)]
#[repr(C)]
struct ModEntry {
    mod_start: u32,
    mod_end: u32,
    string: u32,
    _reserved: u32,
}

/// Read a `T` at physical address `pa`.
fn read<T: FromBytes + IntoBytes>(pa: u64) -> T {
    let mut t = T::new_zeroed();
    read_phys(PhysAddr::new(pa), t.as_mut_bytes());
    t
}

/// A memory map entry: a physical range, and its type.
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub range: PhysRange,
    pub kind: u32,
}

impl Region {
    pub fn available(&self) -> bool {
        self.kind == AVAILABLE
    }
}

pub struct Info {
    pa: u64,
    raw: RawInfo,
}

impl Info {
    /// The information at `pa`.
    pub fn new(pa: u64) -> Info {
        Info { pa, raw: read(pa) }
    }

    fn has(&self, flag: u32) -> bool {
        self.raw.flags & flag != 0
    }

    /// The memory map, if the loader gave one.
    pub fn memory_map(&self) -> Option<impl Iterator<Item = Region> + '_> {
        if !self.has(FLAG_MMAP) {
            return None;
        }
        let mut at = u64::from(self.raw.mmap_addr);
        let end = at + u64::from(self.raw.mmap_length);
        Some(core::iter::from_fn(move || {
            if at + size_of::<MmapEntry>() as u64 > end {
                return None;
            }
            let MmapEntry { size, base_addr, length, kind } = read(at);
            at += size_of::<u32>() as u64 + u64::from(size);
            Some(Region {
                range: PhysRange::with_end(base_addr, base_addr.saturating_add(length)),
                kind,
            })
        }))
    }

    /// The memory the multiboot data occupies: the info, the memory map, the
    /// command line, and the modules.
    pub fn used(&self) -> Vec<PhysRange> {
        let mut used = Vec::new();
        used.push(PhysRange::with_len(self.pa, INFO_SIZE));
        if self.has(FLAG_MMAP) {
            let (start, len) = (self.raw.mmap_addr, self.raw.mmap_length);
            used.push(PhysRange::with_len(start.into(), len as usize));
        }
        if self.has(FLAG_CMDLINE) {
            let start = u64::from(self.raw.cmdline);
            used.push(PhysRange::with_len(start, cstr_len(start) + 1));
        }
        if self.has(FLAG_MODS) {
            let start = u64::from(self.raw.mods_addr);
            let count = self.raw.mods_count as usize;
            used.push(PhysRange::with_len(start, count * size_of::<ModEntry>()));
            for m in 0..count {
                let entry: ModEntry = read(start + (m * size_of::<ModEntry>()) as u64);
                used.push(PhysRange::with_end(entry.mod_start.into(), entry.mod_end.into()));
                if entry.string != 0 {
                    let string = u64::from(entry.string);
                    used.push(PhysRange::with_len(string, cstr_len(string) + 1));
                }
            }
        }
        used
    }
}

/// The length of the NUL-terminated string at `pa`, at most CMDLINE_MAX.
fn cstr_len(pa: u64) -> usize {
    let mut buf = [0; 64];
    let mut len = 0;
    while len < CMDLINE_MAX {
        read_phys(PhysAddr::new(pa + len as u64), &mut buf);
        match buf.iter().position(|&b| b == 0) {
            Some(n) => return len + n,
            None => len += buf.len(),
        }
    }
    CMDLINE_MAX
}

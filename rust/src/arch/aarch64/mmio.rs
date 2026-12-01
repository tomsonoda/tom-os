// SPDX-License-Identifier: GPL-2.0-only
//! Memory-mapped device registers, and the address space.

use core::arch::asm;
use core::sync::atomic::{AtomicUsize, Ordering};

/// A block of device registers.
#[derive(Clone, Copy)]
pub struct Registers(usize);

impl Registers {
    /// # Safety
    /// `base` must be the address of a device's registers (not of memory
    /// the kernel uses), and all offsets used with the result must be
    /// inside them.
    pub const unsafe fn new(base: usize) -> Registers {
        Registers(base)
    }
    pub fn at(self, offset: usize) -> Registers {
        Registers(self.0 + offset)
    }
    // SAFETY (all accesses below): see `new`
    pub fn read8(self, offset: usize) -> u8 {
        unsafe { ((self.0 + offset) as *const u8).read_volatile() }
    }
    pub fn read16(self, offset: usize) -> u16 {
        unsafe { ((self.0 + offset) as *const u16).read_volatile() }
    }
    pub fn read32(self, offset: usize) -> u32 {
        unsafe { ((self.0 + offset) as *const u32).read_volatile() }
    }
    pub fn write8(self, offset: usize, v: u8) {
        unsafe { ((self.0 + offset) as *mut u8).write_volatile(v) }
    }
    pub fn write16(self, offset: usize, v: u16) {
        unsafe { ((self.0 + offset) as *mut u16).write_volatile(v) }
    }
    pub fn write32(self, offset: usize, v: u32) {
        unsafe { ((self.0 + offset) as *mut u32).write_volatile(v) }
    }
    pub fn write64(self, offset: usize, v: u64) {
        unsafe { ((self.0 + offset) as *mut u64).write_volatile(v) }
    }
}

unsafe extern "C" {
    /// The translation tables set up by the boot code: 512 entries of
    /// 1 GiB, and a pool of tables of 512 entries of 2 MiB.
    static mut __page_table: [u64; 512];
    static mut __page_pool: [[u64; 512]; POOL];

}

const POOL: usize = 16;
static POOL_USED: AtomicUsize = AtomicUsize::new(0);

const GIB: usize = 1 << 30;
const PIECE: usize = 2 << 20;
/// Descriptor bits (see the boot code): a block, inner shareable, accessed,
/// with memory attribute 0 (cached memory) or 2 (memory without caches).
pub const CACHED: u64 = 0x701;
pub const UNCACHED: u64 = 0x709;
const ADDRESS: u64 = 0x0000_FFFF_FFFF_F000;

fn tlb_flush() {
    // SAFETY: forgets cached translations
    unsafe { asm!("dsb ishst", "tlbi vmalle1", "dsb ish", "isb", options(nostack, preserves_flags)) };
}

/// The table of 2 MiB pieces for GiB `i`, made from its 1 GiB entry if
/// there is none yet (the pieces keep that entry's attributes).
unsafe fn pieces(i: usize) -> Option<*mut u64> {
    let l1 = (&raw mut __page_table).cast::<u64>();
    let entry = unsafe { l1.add(i).read_volatile() };
    if entry & 3 == 3 {
        return Some((entry & ADDRESS) as *mut u64);
    }
    let n = POOL_USED.fetch_add(1, Ordering::Relaxed);
    if n >= POOL {
        return None;
    }
    let table = unsafe { (&raw mut __page_pool).cast::<[u64; 512]>().add(n).cast::<u64>() };
    let attributes = entry & !(0x0000_FFFF_C000_0000);
    for j in 0..512 {
        unsafe { table.add(j).write_volatile((i * GIB + j * PIECE) as u64 | attributes) };
    }
    // break before make: no entry for a moment, then the table
    unsafe { l1.add(i).write_volatile(0) };
    tlb_flush();
    unsafe { l1.add(i).write_volatile(table as u64 | 3) };
    tlb_flush();
    Some(table)
}

/// Maps the 2 MiB pieces for which `wanted(piece address)` holds, among
/// those that touch `base..base + size`, with `attributes`.
///
/// # Safety
/// Every piece mapped must be memory (or a device that tolerates reads
/// ahead), and nothing may be using what it was mapped as before.
pub unsafe fn map_pieces(base: usize, size: usize, attributes: u64, wanted: impl Fn(usize) -> bool) {
    let (first, end) = (base & !(PIECE - 1), (base + size).div_ceil(PIECE) * PIECE);
    let mut piece = first;
    while piece < end && piece < 512 * GIB {
        if wanted(piece) {
            if let Some(table) = unsafe { pieces(piece / GIB) } {
                unsafe { table.add(piece % GIB / PIECE).write_volatile(piece as u64 | attributes) };
            }
        }
        piece += PIECE;
    }
    tlb_flush();
}

/// Maps `base..base + size` as cached memory, in the 2 MiB pieces that lie
/// wholly inside it (the caller keeps to those).
///
/// # Safety
/// The range must be memory, according to the boot loader.
pub unsafe fn map_memory(base: usize, size: usize) {
    unsafe { map_pieces(base, size, CACHED, |piece| piece >= base && piece + PIECE <= base + size) };
}

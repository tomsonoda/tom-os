// SPDX-License-Identifier: GPL-2.0-only
//! Parts of the Qualcomm chip in the Nothing Phone (3a) that several
//! drivers need: the power controller (RPMh), which switches supplies and
//! buses on, the unit between devices and memory (SMMU), and memory for
//! devices that read and write it themselves.

use alloc::format;
use alloc::string::String;
use core::arch::asm;
use core::fmt::Write;

use super::mmio::Registers;
use super::{boot, fdt};
use crate::cpu;

/// the power controller's command slots that belong to the main CPUs' system
const POWER: usize = 0x17A2_0000;
const POWER_SLOTS: usize = 0xD00;
/// the list of what the power controller can switch, left in memory by the firmware
const POWER_LIST: usize = 0x81C6_0000;
/// the unit that decides which memory devices may reach (an ARM SMMU)
pub const GATE: usize = 0x1500_0000;

/// Waits for earlier writes to memory.
/// Random bytes from the random number generator (the device tree calls it
/// "qcom,msm-rng"; Linux "qcom,trng"): a status register whose bit 0 says
/// that a word is ready, and the word. The phone's device tree says it
/// needs no clock and no set-up. How many bytes, and from what.
pub fn random(out: &mut [u8]) -> (usize, &'static str) {
    let Some(tree) = fdt::tree() else { return (0, "") };
    let Some(reg) = tree.compatible("qcom,msm-rng").or_else(|| tree.compatible("qcom,trng")).and_then(|n| n.property("reg")) else {
        return (0, "");
    };
    // one cell each for address and size in the phone's tree (its "soc" bus
    // says so), two in Linux's; assembled byte by byte, as the tree may be
    // in device memory
    let base = match reg.len() {
        8 => reg[..4].iter().fold(0usize, |v, &b| v << 8 | b as usize),
        16 => reg[..8].iter().fold(0usize, |v, &b| v << 8 | b as usize),
        _ => return (0, ""),
    };
    if base == 0 || base >= 1 << 32 {
        return (0, "");
    }
    // SAFETY: the generator's registers, as the device tree says
    let rng = unsafe { Registers::new(base) };
    let mut n = 0;
    for chunk in out.chunks_mut(4) {
        if !wait_for(10, || rng.read32(4) & 1 == 1) {
            break;
        }
        chunk.copy_from_slice(&rng.read32(0).to_le_bytes()[..chunk.len()]);
        n += chunk.len();
    }
    (n, "the phone's random number generator")
}

pub fn barrier() {
    // SAFETY: changes nothing
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

pub fn wait_ms(ms: u64) {
    let end = cpu::time_ms() + ms;
    while cpu::time_ms() < end {
        core::hint::spin_loop();
    }
}

/// Waits until `done()` holds, `ms` at most (and at least a few thousand
/// tries, should the clock not move).
pub fn wait_for(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = cpu::time_ms() + ms;
    let mut tries = 0u32;
    loop {
        if done() {
            return true;
        }
        tries += 1;
        if cpu::time_ms() > end && tries > 10_000 {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Writes what the caches hold of `addr..addr + len` to memory and makes
/// them forget it: the DMA engine reads and writes memory itself.
pub fn flush(addr: usize, len: usize) {
    let mut line = addr & !63;
    while line < addr + len {
        // SAFETY: cleans and drops a cache line; changes no data
        unsafe { asm!("dc civac, {}", in(reg) line, options(nostack, preserves_flags)) };
        line += 64;
    }
    // SAFETY: waits for the above
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

/// Memory below 4 GiB for devices that read and write memory themselves,
/// at `offset`, of `size` bytes: the boot loader keeps a region for its
/// screen that is larger than the screen needs, and this is counted from
/// the first 2 MiB boundary after the pixels. None if it would reach
/// beyond the region or into the heap. (Mapped as device registers: to be
/// read and written in single aligned words.)
pub fn low_memory(offset: usize, size: usize) -> Option<usize> {
    const PIECE: usize = 2 << 20;
    let fb = boot::framebuffer()?;
    let (region, region_size) = fdt::tree()?.named("splash_region")?.reg(0)?;
    let block = (fb.base + fb.stride * fb.height).div_ceil(PIECE) * PIECE + offset;
    let (heap, heap_size) = boot::heap();
    let inside = fb.base >= region && block + size <= region + region_size && block + size <= 1 << 32;
    let in_heap = block < heap + heap_size && heap < block + size;
    (inside && !in_heap).then_some(block)
}

/// What a device is to see of memory: `size` bytes (whole pages, 2 MiB at
/// most) at `block`, under the address `address` (a 2 MiB boundary).
#[derive(Clone, Copy)]
pub struct Window<'a> {
    /// the numbers the device goes by (two at most)
    pub streams: &'a [u32],
    pub block: usize,
    pub size: usize,
    /// three zeroed pages for the translation tables
    pub tables: usize,
    pub address: usize,
    /// the memory is behind the caches
    pub cached: bool,
    /// if the firmware left an entry for the device, change it
    pub take: bool,
    /// the translation to use (None: one that is free)
    pub bank: Option<usize>,
}

/// The entry the unit has for a device: its index, and what happens to the
/// device's accesses.
pub fn gate_entry(stream: u32) -> Option<(usize, u32)> {
    // SAFETY: the unit's registers
    let g = unsafe { Registers::new(GATE) };
    (0..(g.read32(0x20) & 0xFF) as usize)
        .map(|i| (i, g.read32(0x800 + 4 * i)))
        .find(|(_, entry)| entry >> 31 != 0 && (entry ^ stream) & !(entry >> 16) & 0x7FFF == 0)
        .map(|(i, _)| (i, g.read32(0xC00 + 4 * i)))
}

/// Lets a device (`stream`, with a mask of bits not compared) reach all
/// memory, through a translation that translates nothing: the way the boot
/// loader gives the devices it uses.
pub fn let_through(stream: u32, mask: u32) -> Result<(), String> {
    // SAFETY: the unit's registers
    let g = unsafe { Registers::new(GATE) };
    let (id0, id1) = (g.read32(0x20), g.read32(0x24));
    let (groups, banks) = ((id0 & 0xFF) as usize, (id1 & 0xFF).min(128) as usize);
    let shift = if id1 >> 31 != 0 { 16 } else { 12 };
    if gate_entry(stream).is_some() {
        return Ok(()); // from an earlier time
    }
    let (mut free, mut used) = (None, 0u128);
    for i in 0..groups {
        let action = g.read32(0xC00 + 4 * i);
        if g.read32(0x800 + 4 * i) >> 31 == 0 {
            free = free.or(Some(i));
        } else if action >> 16 & 3 == 0 {
            used |= 1 << (action & 0x7F);
        }
    }
    // (7 is known to work)
    let bank = (7..banks).chain(0..banks.min(7)).find(|b| used >> b & 1 == 0);
    let (Some(i), Some(bank)) = (free, bank) else { return Err(String::from("no way to memory")) };
    // SAFETY: the registers of translation `bank`
    let t = unsafe { Registers::new(gate_bank(bank)) };
    t.write32(0, 0);
    g.write32((1 << shift) + 0x800 + 4 * bank, 1);
    g.write32((1 << shift) + 4 * bank, 0x1_F000);
    [0x30, 0x10, 0x20, 0x24, 0x28, 0x2C, 0x38, 0x3C].into_iter().for_each(|r| t.write32(r, 0));
    t.write32(0x618, 0); // forget anything cached
    t.write32(0x7F0, 0);
    wait_for(10, || t.read32(0x7F4) & 1 == 0);
    t.write32(0x58, !0);
    t.write32(0, 0xE0);
    g.write32(0xC00 + 4 * i, bank as u32);
    g.write32(0x800 + 4 * i, 1 << 31 | mask << 16 | stream);
    Ok(())
}

/// Sends the devices of entry `index` to what `action` says.
pub fn set_gate_entry(index: usize, action: u32) {
    // SAFETY: the unit's registers
    unsafe { Registers::new(GATE) }.write32(0xC00 + 4 * index, action);
}

/// The registers of translation `bank`.
pub fn gate_bank(bank: usize) -> usize {
    // SAFETY: the unit's registers
    let id1 = unsafe { Registers::new(GATE) }.read32(0x24);
    let (shift, pages) = (if id1 >> 31 != 0 { 16 } else { 12 }, 1usize << ((id1 >> 28 & 7) + 1));
    GATE + ((pages + bank) << shift)
}

/// Lets a device reach memory as `w` says: the unit between devices and
/// memory (an ARM SMMU) turns away devices it has no entry for, and the
/// firmware then restarts the phone. As Linux and Android do on this chip:
/// an entry sends the device to a translation of its own, whose tables map
/// the window and nothing else. (An entry that says "let through" is
/// refused by the firmware.) Returns what it did, for a report, where the
/// registers of that translation are (0 if there is none), and the address
/// the device has to use for `w.block`.
pub fn open_gate(w: &Window) -> (String, usize, usize) {
    let Window { streams, block, size, tables, address, cached, take, bank } = *w;
    // SAFETY: the unit's registers
    let g = unsafe { Registers::new(GATE) };
    let (control, id0, id1, id2) = (g.read32(0), g.read32(0x20), g.read32(0x24), g.read32(0x38));
    let (groups, banks) = ((id0 & 0xFF).min(128) as usize, (id1 & 0xFF) as usize);
    let (shift, pages) = (if id1 >> 31 != 0 { 16 } else { 12 }, 1usize << ((id1 >> 28 & 7) + 1));
    let mut text = format!("gate {control:#x} {groups}/{banks}");
    if groups == 0 || banks == 0 {
        return (text, 0, block);
    }
    // an entry: which device numbers (with a mask of bits not compared),
    // and what happens to them; note the translations already in use
    let (mut free, mut used) = ([None; 2], 0u128);
    let mut taken = None;
    for i in 0..groups {
        let (entry, action) = (g.read32(0x800 + 4 * i), g.read32(0xC00 + 4 * i));
        if entry >> 31 == 0 {
            if let Some(slot) = free.iter_mut().find(|f| f.is_none()) {
                *slot = Some(i);
            }
        } else if streams.iter().any(|s| (entry ^ s) & !(entry >> 16) & 0x7FFF == 0) {
            // the firmware has an entry for one of them already
            let _ = write!(text, " has {i}:{entry:#x}:{action:#x}");
            if !take || entry >> 16 & 0x7FFF > 0xF {
                return (text, 0, block); // leave it (or it is other devices', too)
            }
            taken = Some(i);
            if action >> 16 & 3 == 0 {
                used |= 1 << (action & 0x7F);
            }
        } else if action >> 16 & 3 == 0 {
            used |= 1 << (action & 0x7F);
        }
    }
    let (Some(_), Some(bank)) = (taken.or(free[streams.len() - 1]), bank.or((0..banks.min(128)).find(|b| used >> b & 1 == 0))) else {
        text.push_str(" full");
        return (text, 0, block);
    };
    // The tables: three levels for addresses of 39 bits, 4 KiB pages. One
    // entry at each of the upper levels, then one for each shared page.
    let table = |n: usize| tables + 4096 * n;
    let set = |n: usize, index: usize, value: u64| {
        // SAFETY: inside the shared memory, aligned
        unsafe { ((table(n) + 8 * index) as *mut u64).write_volatile(value) };
    };
    set(0, address >> 30, table(1) as u64 | 3);
    set(1, address >> 21 & 0x1FF, table(2) as u64 | 3);
    for page in 0..size / 4096 {
        // a page of memory: read and write, attributes 1 (cached),
        // shared between CPUs, accessed, not global
        let attributes = 3 | 1 << 2 | 1 << 6 | 3 << 8 | 1 << 10 | 1 << 11 | 1 << 54;
        set(2, (address >> 12 & 0x1FF) + page, (block + 4096 * page) as u64 | attributes);
    }
    if cached {
        flush(tables, 3 * 4096);
    }
    // the translation's registers (as Linux's arm_smmu_write_context_bank)
    let registers = GATE + ((pages + bank) << shift);
    // SAFETY: the registers of translation `bank`
    let t = unsafe { Registers::new(registers) };
    let asid = bank as u32;
    t.write32(0x00, 0); // off while it is set up
    g.write32((1 << shift) + 0x800 + 4 * bank, 1); // tables of the 64-bit kind
    g.write32((1 << shift) + 4 * bank, 1 << 16 | 3 << 8 | 0xF << 12 | asid << 24); // stage 1 only
    t.write32(0x10, (id2 >> 4 & 0xF).min(5)); // as wide addresses out as the unit has
    t.write32(0x30, 25 | 1 << 8 | 1 << 10 | 3 << 12 | 1 << 23); // 39 bits in, cached walks, no upper half
    t.write32(0x20, table(0) as u32);
    t.write32(0x24, (table(0) as u64 >> 32) as u32 | asid << 16);
    t.write32(0x28, 0);
    t.write32(0x2C, asid << 16);
    t.write32(0x38, 0x04_FF_44); // attributes 0: uncached, 1: cached, 2: device
    t.write32(0x3C, 0);
    t.write32(0x610, asid); // forget anything cached for it
    t.write32(0x7F0, 0);
    wait_for(10, || t.read32(0x7F4) & 1 == 0);
    t.write32(0x00, 1 | 1 << 1 | 1 << 2 | 1 << 5 | 1 << 12); // on; faults answered with an error
    let _ = write!(text, " bank {bank} {:#x} entries", t.read32(0));
    if let Some(i) = taken {
        // (its number stays as it is)
        g.write32(0xC00 + 4 * i, bank as u32);
        let _ = write!(text, " {i}:{:#x}", g.read32(0xC00 + 4 * i));
        return (text, registers, address);
    }
    for (i, &stream) in free.into_iter().flatten().zip(streams) {
        g.write32(0xC00 + 4 * i, bank as u32);
        g.write32(0x800 + 4 * i, 1 << 31 | stream);
        let _ = write!(text, " {i}:{:#x}", g.read32(0xC00 + 4 * i));
    }
    (text, registers, address)
}

/// The register of the supply `name` in the power controller's list.
pub fn supply(name: &[u8]) -> Option<u32> {
    let base = fdt::tree().and_then(|t| t.compatible("qcom,cmd-db")?.reg(0)).map_or(POWER_LIST, |r| r.0);
    // SAFETY: the firmware's list, read byte by byte
    let list = unsafe { Registers::new(base) };
    let u16_at = |at: usize| list.read8(at) as usize | (list.read8(at + 1) as usize) << 8;
    if [4, 5, 6, 7].map(|i| list.read8(i)) != [0xDB, 0x30, 0x03, 0x0C] {
        return None;
    }
    // eight groups; each names where its entries of 24 bytes begin
    // (after the 144-byte header) and how many they are
    for group in 0..8 {
        let header = 8 + 16 * group;
        if u16_at(header) == 0 {
            break;
        }
        let (entries, count) = (144 + u16_at(header + 2), u16_at(header + 6));
        for i in 0..count.min(512) {
            let entry = entries + 24 * i;
            let same = (0..8).all(|j| list.read8(entry + j) == name.get(j).copied().unwrap_or(0));
            if same {
                return Some((0..4).fold(0, |v, j| v | (list.read8(entry + 16 + j) as u32) << (8 * j)));
            }
        }
    }
    None
}

/// Asks the power controller to write `value` to its register `address`,
/// through the first command slot; true if it says it has.
pub fn power_request(address: u32, value: u32) -> bool {
    // SAFETY: the power controller's registers
    let controller = unsafe { Registers::new(POWER) };
    // the layout changed with version 3 of the controller
    let v3 = controller.read32(0) >> 16 & 0xFF >= 3;
    let (control, enable, message) = if v3 { (0x24, 0x2C, 0x34) } else { (0x14, 0x1C, 0x30) };
    let slot = controller.at(POWER_SLOTS);
    let clear = || {
        let c = slot.read32(control) & !(1 << 24);
        slot.write32(control, c);
        slot.write32(control, c & !(1 << 16));
    };
    clear();
    slot.write32(message, 8 | 1 << 8 | 1 << 16); // a write, to be answered
    slot.write32(message + 4, address);
    slot.write32(message + 8, value);
    slot.write32(enable, 1);
    slot.write32(control, 1 << 16);
    slot.write32(control, 1 << 16 | 1 << 24); // go
    let answered = wait_for(100, || slot.read32(message + 12) & 1 << 16 != 0 || slot.read32(4) & 1 != 0);
    slot.write32(enable, 0);
    slot.write32(8, 1);
    clear();
    answered
}

/// Asks for a bus between devices and memory to be clocked, by the name
/// the power controller has for it: the firmware switches off those nobody
/// has asked for. A request says how much is wanted of it, here as much as
/// can be said. Returns what happened, for a report.
pub fn bus_on(name: &str) -> String {
    const COMMIT: u32 = 1 << 30;
    const VALID: u32 = 1 << 29;
    let mut text = String::from("bus");
    let answer = match supply(name.as_bytes()) {
        Some(address) if power_request(address, COMMIT | VALID | 0x3FFF << 14 | 0x3FFF) => "on",
        Some(_) => "no answer",
        None => "unknown",
    };
    let _ = write!(text, " {name}:{answer}");
    text
}

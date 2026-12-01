// SPDX-License-Identifier: GPL-2.0-only
//! The Nothing Phone (3a)'s storage (UFS), of which tom-os uses a small part
//! that belongs to none of Android's partitions: 64 MiB near the end of
//! logical unit 4.
//!
//! The boot loader leaves the controller running with nothing to do, and
//! the device asleep. It is used as it is, with one request at a time.
//!
//! Everything else on the device is Android's, and writing there could keep
//! the phone from starting. So: requests are made by the functions below
//! only, the one that writes adds where our part starts and refuses anything
//! beyond its end, and before the part is used at all the partition table is
//! read to see that it is nobody's.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::mmio::Registers;
use super::{fdt, qcom};
use crate::cpu;
use crate::snapshot::{BLOCK, Disk, crc32};

const CONTROLLER: usize = 0x1D8_4000;
const CLOCKS: usize = 0x10_0000;
/// its number at the unit between devices and memory
const STREAM: u32 = 0x60;

/// our part, in blocks of logical unit 4
const UNIT: u8 = 4;
const UNIT_BLOCKS: u32 = 1_048_576;
const START: u32 = 1_030_144;
const COUNT: u32 = 16_384;

// registers
const VERSION: usize = 0x08;
const EVENTS: usize = 0x20;
const STATE: usize = 0x30;
const ENABLED: usize = 0x34;
const LIST: usize = 0x50;
const DOORBELL: usize = 0x58;
const RUN: usize = 0x60;

// memory shared with the controller
const OFFSET: usize = 0x18_0000;
const COMMAND: usize = 0x1000;
const ANSWER: usize = 0x200;
const PIECES: usize = 0x400;
const DATA: usize = 0x2000;
/// how much goes in one request, in blocks
const MOST: usize = 16;

enum Way {
    None,
    In,
    Out,
}

pub struct Ufs {
    r: Registers,
    /// the shared memory, and where it is
    m: Registers,
    at: usize,
    /// it has stopped answering
    dead: bool,
}

/// Our part of the storage, if this is the phone and whoever made the image
/// chose to use it (`storage=1`): it has been tried on one phone only.
pub fn open() -> Option<Result<Ufs, String>> {
    let tree = fdt::tree()?;
    tree.compatible("qcom,ufshc")?;
    tree.compatible("qcom,volcano-pinctrl")?;
    if !crate::mem::arg("storage").is_some_and(|v| v.starts_with('1')) {
        return None;
    }
    let at = qcom::low_memory(OFFSET, DATA + MOST * BLOCK)?;
    Some(start(at))
}

fn start(at: usize) -> Result<Ufs, String> {
    // (reading the registers of a controller without clocks stops the phone)
    // SAFETY: the clock controller's registers
    let clocks = unsafe { Registers::new(CLOCKS) };
    if [0x7_7018, 0x7_7024, 0x7_7068, 0x7_70E4].into_iter().any(|c| clocks.read32(c) >> 31 != 0) {
        return Err(String::from("the storage is off"));
    }
    // SAFETY: the controller's registers
    let r = unsafe { Registers::new(CONTROLLER) };
    let (version, state) = (r.read32(VERSION), r.read32(STATE));
    if version != 0x300 || r.read32(ENABLED) != 1 || state & 0xF != 0xF || r.read32(DOORBELL) != 0 {
        return Err(format!("the storage is in an unexpected state ({version:#x} {state:#x})"));
    }
    // its accesses to memory must arrive as they are
    let way = qcom::gate_entry(STREAM).map(|e| e.1);
    let open = way.is_some_and(|action| {
        let bank = (action & 0x7F) as usize;
        // SAFETY: the registers of a translation
        action >> 16 & 3 == 0 && unsafe { Registers::new(qcom::gate_bank(bank)) }.read32(0) & 1 == 0
    });
    if !open {
        return Err(format!("the storage has no way to memory ({way:x?})"));
    }
    let len = DATA + MOST * BLOCK;
    qcom::flush(at, len);
    // SAFETY: memory nothing else uses
    let m = unsafe { Registers::new(at) };
    (0..len).step_by(8).for_each(|i| m.write64(i, 0));
    r.write32(RUN, 0);
    qcom::wait_for(10, || r.read32(STATE) & 2 != 0);
    r.write32(LIST, at as u32);
    r.write32(LIST + 4, 0);
    qcom::barrier();
    r.write32(RUN, 1);
    let mut u = Ufs { r, m, at, dead: false };
    // awake, and as expected?
    u.request(0xD0, &[0x1B, 0, 0, 0, 0x10, 0], Way::None, 0)?;
    u.request(UNIT, &[0x25], Way::In, 8)?;
    let size = u.copy(8);
    let size = |i: usize| u32::from_be_bytes([size[i], size[i + 1], size[i + 2], size[i + 3]]);
    if (size(0), size(4)) != (UNIT_BLOCKS - 1, BLOCK as u32) {
        return Err(format!("the storage has another size ({} {})", size(0), size(4)));
    }
    u.check_table()?;
    Ok(u)
}

impl Ufs {
    /// One request; what comes in is then at DATA. Not for writing: `write`.
    fn request(&mut self, unit: u8, command: &[u8], way: Way, len: usize) -> Result<(), String> {
        for _ in 0..4 {
            let Some((key, code)) = self.once(unit, command, &way, len)? else { return Ok(()) };
            // (6: it has something to tell first, about having been started)
            if key != 6 {
                return Err(format!("the storage refuses {:#x} ({key:#x} {code:#x})", command[0]));
            }
        }
        Err(format!("the storage does not do {:#x}", command[0]))
    }

    /// None if it was done; otherwise the kind of trouble and its code.
    fn once(&mut self, unit: u8, command: &[u8], way: &Way, len: usize) -> Result<Option<(u8, u8)>, String> {
        if self.dead {
            return Err(String::from("the storage does not answer"));
        }
        let (direction, flags) = match way {
            Way::None => (0, 0),
            Way::In => (2 << 25, 0x40),
            Way::Out => (1 << 25, 0x20),
        };
        let mut packet = vec![0u8; 32];
        packet[..3].copy_from_slice(&[1, flags, unit]);
        packet[12..16].copy_from_slice(&(len as u32).to_be_bytes());
        packet[16..16 + command.len()].copy_from_slice(command);
        (0..DATA - COMMAND).step_by(8).for_each(|i| self.m.write64(COMMAND + i, 0));
        self.put(COMMAND, &packet);
        if len != 0 {
            for (i, w) in [(self.at + DATA) as u32, 0, 0, len as u32 - 1].into_iter().enumerate() {
                self.m.write32(COMMAND + PIECES + 4 * i, w);
            }
        }
        let entry = [
            1 << 28 | direction | 1 << 24, 0, 0xF, 0, (self.at + COMMAND) as u32, 0,
            (ANSWER as u32 / 4) << 16 | 0x80, (PIECES as u32 / 4) << 16 | (len != 0) as u32,
        ];
        entry.into_iter().enumerate().for_each(|(i, w)| self.m.write32(4 * i, w));
        qcom::barrier();
        self.r.write32(EVENTS, self.r.read32(EVENTS));
        self.r.write32(DOORBELL, 1);
        let end = cpu::time_ms() + 5000;
        while self.r.read32(DOORBELL) & 1 != 0 {
            if cpu::time_ms() > end {
                self.dead = true;
                return Err(String::from("the storage does not answer"));
            }
            core::hint::spin_loop();
        }
        qcom::barrier();
        let status = self.m.read32(8) & 0xFF;
        let answer = self.m.read32(COMMAND + ANSWER + 4).to_le_bytes();
        if status != 0 {
            return Err(format!("the storage's controller reports {status}"));
        }
        if answer[2] == 0 && answer[3] == 0 {
            return Ok(None);
        }
        let sense: Vec<u8> =
            (0..5).flat_map(|i| self.m.read32(COMMAND + ANSWER + 32 + 4 * i).to_le_bytes()).collect();
        Ok(Some((sense[4] & 0xF, sense[14])))
    }

    fn put(&self, at: usize, data: &[u8]) {
        for (i, c) in data.chunks_exact(4).enumerate() {
            self.m.write32(at + 4 * i, u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        }
    }

    fn copy(&self, len: usize) -> Vec<u8> {
        let mut out: Vec<u8> = (0..len.div_ceil(4)).flat_map(|i| self.m.read32(DATA + 4 * i).to_le_bytes()).collect();
        out.truncate(len);
        out
    }

    /// Reads blocks of unit 4, from anywhere on it.
    fn read_unit(&mut self, at: u32, blocks: usize) -> Result<Vec<u8>, String> {
        let a = at.to_be_bytes();
        self.request(UNIT, &[0x28, 0, a[0], a[1], a[2], a[3], 0, 0, blocks as u8, 0], Way::In, blocks * BLOCK)?;
        Ok(self.copy(blocks * BLOCK))
    }

    /// Is our part nobody's, according to the partition table?
    fn check_table(&mut self) -> Result<(), String> {
        let bad = |what: &str| Err(format!("the partition table is not as expected ({what})"));
        let mut head = self.read_unit(1, 1)?;
        let number = |b: &[u8], at: usize| u64::from_le_bytes(core::array::from_fn(|i| b[at + i]));
        let word = |b: &[u8], at: usize| u32::from_le_bytes(core::array::from_fn(|i| b[at + i]));
        let (len, check) = (word(&head, 12) as usize, word(&head, 16));
        head[16..20].fill(0);
        if head[..8] != *b"EFI PART" || !(92..=BLOCK).contains(&len) || crc32(&head[..len]) != check {
            return bad("header");
        }
        let (first, last, at) = (number(&head, 40), number(&head, 48), number(&head, 72));
        let (count, size, check) = (word(&head, 80) as usize, word(&head, 84) as usize, word(&head, 88));
        let bytes = count * size;
        if size != 128 || count > 512 || at > 64 {
            return bad("entries");
        }
        let mut table = Vec::new();
        for i in 0..bytes.div_ceil(BLOCK) {
            table.extend(self.read_unit(at as u32 + i as u32, 1)?);
        }
        table.truncate(bytes);
        if crc32(&table) != check {
            return bad("check value");
        }
        let (ours, end) = (START as u64, (START + COUNT) as u64);
        if ours < first || end - 1 > last {
            return bad("range");
        }
        let used = table.chunks_exact(128).filter(|e| e[..16].iter().any(|&b| b != 0));
        if used.into_iter().any(|e| number(e, 32) < end && number(e, 40) >= ours) {
            return bad("the place is taken");
        }
        Ok(())
    }
}

impl Disk for Ufs {
    fn blocks(&self) -> usize {
        COUNT as usize
    }

    fn read(&mut self, at: usize, data: &mut [u8]) -> Result<(), String> {
        for (i, piece) in data.chunks_mut(MOST * BLOCK).enumerate() {
            let block = at + i * MOST;
            if block + piece.len().div_ceil(BLOCK) > COUNT as usize {
                return Err(String::from("outside of our part"));
            }
            let got = self.read_unit(START + block as u32, piece.len().div_ceil(BLOCK))?;
            piece.copy_from_slice(&got[..piece.len()]);
        }
        Ok(())
    }

    /// The only function that writes to the device.
    fn write(&mut self, at: usize, data: &[u8]) -> Result<(), String> {
        let blocks = data.len() / BLOCK;
        let inside = at.checked_add(blocks).is_some_and(|end| end <= COUNT as usize);
        if data.len() % BLOCK != 0 || !inside {
            return Err(String::from("outside of our part"));
        }
        for (i, piece) in data.chunks(MOST * BLOCK).enumerate() {
            let a = (START + (at + i * MOST) as u32).to_be_bytes();
            self.put(DATA, piece);
            let n = (piece.len() / BLOCK) as u8;
            // (8: not only into its cache)
            self.request(UNIT, &[0x2A, 8, a[0], a[1], a[2], a[3], 0, 0, n, 0], Way::Out, piece.len())?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        self.request(UNIT, &[0x35], Way::None, 0)
    }
}

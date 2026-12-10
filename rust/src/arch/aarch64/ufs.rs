// SPDX-License-Identifier: GPL-2.0-only
//! The Nothing Phone (3a)'s storage (UFS). tom-os uses two parts of it:
//!
//! - to keep apps and settings, 64 MiB near the end of logical unit 4 that
//!   belong to none of Android's partitions (`open`, the only part that is
//!   ever written);
//! - to read a language model from, the "userdata" partition of logical
//!   unit 0, where it was put with `fastboot flash userdata` (`userdata`,
//!   read only).
//!
//! The boot loader leaves the controller running with nothing to do, and
//! the device asleep. It is used as it is, with one request at a time, by
//! whichever of the two asks (one controller, shared).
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
use crate::rt::KCell;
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
/// how much goes in one request through our buffer, in blocks
const MOST: usize = 16;
/// how much goes in one request straight to memory, in blocks (1 MiB)
const MOST_DIRECT: usize = 256;
/// a piece of a request's memory, at most
const PIECE: usize = 256 << 10;
/// how many pieces fit in the list
const MAX_PIECES: usize = (DATA - COMMAND - PIECES) / 16;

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
    /// it reaches memory above 4 GiB
    wide: bool,
}

/// The controller, once started (or why it could not be).
static STARTED: KCell<Option<Result<Ufs, String>>> = KCell::new(None);

/// Is this the phone whose storage this is?
pub fn this_phone() -> bool {
    fdt::tree().is_some_and(|t| t.compatible("qcom,ufshc").is_some() && t.compatible("qcom,volcano-pinctrl").is_some())
}

/// Runs `f` with the controller, starting it the first time.
fn controller<R>(f: impl FnOnce(&mut Ufs) -> Result<R, String>) -> Result<R, String> {
    // (the model reads its experts on another core: a second user at that
    // moment is refused, not a panic)
    STARTED.try_with(|c| {
        if c.is_none() {
            let at = qcom::low_memory(OFFSET, DATA + MOST * BLOCK).ok_or(String::from("no memory for the storage"));
            *c = Some(at.and_then(start));
        }
        match c.as_mut() {
            Some(Ok(u)) => f(u),
            Some(Err(e)) => Err(e.clone()),
            None => Err(String::from("no storage")),
        }
    })
    .unwrap_or_else(|| Err(String::from("the storage is in use")))
}

/// Our part of the storage, if this is the phone and whoever made the image
/// chose to use it (`storage=1`): it has been tried on one phone only.
pub fn open() -> Option<Result<Part, String>> {
    if !this_phone() || !crate::mem::arg("storage").is_some_and(|v| v.starts_with('1')) {
        return None;
    }
    Some(
        controller(|u| {
            u.request(UNIT, &[0x25], Way::In, 8)?;
            let size = u.copy(8);
            let size = |i: usize| u32::from_be_bytes([size[i], size[i + 1], size[i + 2], size[i + 3]]);
            if (size(0), size(4)) != (UNIT_BLOCKS - 1, BLOCK as u32) {
                return Err(format!("the storage has another size ({} {})", size(0), size(4)));
            }
            u.check_table()
        })
        .map(|_| Part),
    )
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
    // (capabilities: bit 24, addresses of 64 bits)
    let wide = r.read32(0) >> 24 & 1 != 0;
    let mut u = Ufs { r, m, at, dead: false, wide };
    // awake?
    u.request(0xD0, &[0x1B, 0, 0, 0, 0x10, 0], Way::None, 0)?;
    Ok(u)
}

impl Ufs {
    /// One request; what comes in is then at DATA. Not for writing: `write`.
    fn request(&mut self, unit: u8, command: &[u8], way: Way, len: usize) -> Result<(), String> {
        self.request_to(unit, command, way, len, None)
    }

    /// One request; what comes in goes to DATA, or to memory at `to`.
    fn request_to(&mut self, unit: u8, command: &[u8], way: Way, len: usize, to: Option<usize>) -> Result<(), String> {
        for _ in 0..4 {
            let Some((key, code)) = self.once(unit, command, &way, len, to)? else { return Ok(()) };
            // (6: it has something to tell first, about having been started)
            if key != 6 {
                return Err(format!("the storage refuses {:#x} ({key:#x} {code:#x})", command[0]));
            }
        }
        Err(format!("the storage does not do {:#x}", command[0]))
    }

    /// None if it was done; otherwise the kind of trouble and its code.
    fn once(&mut self, unit: u8, command: &[u8], way: &Way, len: usize, to: Option<usize>) -> Result<Option<(u8, u8)>, String> {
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
        let target = to.unwrap_or(self.at + DATA);
        let pieces = len.div_ceil(PIECE);
        if pieces > MAX_PIECES {
            return Err(String::from("a request too large for the storage"));
        }
        for p in 0..pieces {
            let (at, n) = (target + p * PIECE, (len - p * PIECE).min(PIECE));
            for (i, w) in [at as u32, (at >> 32) as u32, 0, n as u32 - 1].into_iter().enumerate() {
                self.m.write32(COMMAND + PIECES + 16 * p + 4 * i, w);
            }
        }
        let entry = [
            1 << 28 | direction | 1 << 24, 0, 0xF, 0, (self.at + COMMAND) as u32, 0,
            (ANSWER as u32 / 4) << 16 | 0x80, (PIECES as u32 / 4) << 16 | pieces as u32,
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
        self.read_from(UNIT, at, blocks)
    }

    /// Reads blocks of a unit, through our buffer (MOST at most).
    fn read_from(&mut self, unit: u8, at: u32, blocks: usize) -> Result<Vec<u8>, String> {
        let a = at.to_be_bytes();
        self.request(unit, &[0x28, 0, a[0], a[1], a[2], a[3], 0, 0, blocks as u8, 0], Way::In, blocks * BLOCK)?;
        Ok(self.copy(blocks * BLOCK))
    }

    /// Reads blocks of a unit straight into memory at `to` (MOST_DIRECT at
    /// most), which must be memory nobody else uses meanwhile.
    fn read_direct(&mut self, unit: u8, at: u32, blocks: usize, to: usize) -> Result<(), String> {
        let (a, n) = (at.to_be_bytes(), (blocks as u16).to_be_bytes());
        let len = blocks * BLOCK;
        if to + len > 1 << 32 && !self.wide {
            return Err(String::from("the storage reaches no memory above 4 GiB"));
        }
        // nothing of it may be in the caches: neither written back over
        // what comes in, nor read instead of it
        qcom::flush(to, len);
        self.request_to(unit, &[0x28, 0, a[0], a[1], a[2], a[3], 0, n[0], n[1], 0], Way::In, len, Some(to))?;
        qcom::flush(to, len);
        Ok(())
    }

    /// The partition table of a unit: its entries of 128 bytes, and the
    /// first and last block partitions may use.
    fn table(&mut self, unit: u8) -> Result<(Vec<u8>, u64, u64), String> {
        let bad = |what: &str| Err(format!("the partition table is not as expected ({what})"));
        let mut head = self.read_from(unit, 1, 1)?;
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
            table.extend(self.read_from(unit, at as u32 + i as u32, 1)?);
        }
        table.truncate(bytes);
        if crc32(&table) != check {
            return bad("check value");
        }
        Ok((table, first, last))
    }

    /// Is our part nobody's, according to the partition table?
    fn check_table(&mut self) -> Result<(), String> {
        let bad = |what: &str| Err(format!("the partition table is not as expected ({what})"));
        let number = |b: &[u8], at: usize| u64::from_le_bytes(core::array::from_fn(|i| b[at + i]));
        let (table, first, last) = self.table(UNIT)?;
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

/// Our part of logical unit 4 (see `open`).
pub struct Part;

impl Disk for Part {
    fn blocks(&self) -> usize {
        COUNT as usize
    }

    fn read(&mut self, at: usize, data: &mut [u8]) -> Result<(), String> {
        controller(|u| {
            for (i, piece) in data.chunks_mut(MOST * BLOCK).enumerate() {
                let block = at + i * MOST;
                if block + piece.len().div_ceil(BLOCK) > COUNT as usize {
                    return Err(String::from("outside of our part"));
                }
                let got = u.read_unit(START + block as u32, piece.len().div_ceil(BLOCK))?;
                piece.copy_from_slice(&got[..piece.len()]);
            }
            Ok(())
        })
    }

    /// Writes to our part. (The only other function that writes to the
    /// device is `Userdata::write`.)
    fn write(&mut self, at: usize, data: &[u8]) -> Result<(), String> {
        let blocks = data.len() / BLOCK;
        let inside = at.checked_add(blocks).is_some_and(|end| end <= COUNT as usize);
        if data.len() % BLOCK != 0 || !inside {
            return Err(String::from("outside of our part"));
        }
        controller(|u| {
            for (i, piece) in data.chunks(MOST * BLOCK).enumerate() {
                let a = (START + (at + i * MOST) as u32).to_be_bytes();
                u.put(DATA, piece);
                let n = (piece.len() / BLOCK) as u8;
                // (8: not only into its cache)
                u.request(UNIT, &[0x2A, 8, a[0], a[1], a[2], a[3], 0, 0, n, 0], Way::Out, piece.len())?;
            }
            Ok(())
        })
    }

    fn flush(&mut self) -> Result<(), String> {
        controller(|u| u.request(UNIT, &[0x35], Way::None, 0))
    }
}

/// Android's "userdata" partition, to read a language model from: where it
/// starts on logical unit 0 and how long it is, in blocks. Only read.
#[derive(Clone, Copy)]
pub struct Userdata {
    start: u64,
    blocks: u64,
}

/// The userdata partition, if this is the phone.
pub fn userdata() -> Option<Result<Userdata, String>> {
    if !this_phone() {
        return None;
    }
    Some(controller(|u| {
        let (table, _, _) = u.table(0)?;
        let number = |b: &[u8], at: usize| u64::from_le_bytes(core::array::from_fn(|i| b[at + i]));
        let name: Vec<u8> = "userdata".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let e = table
            .chunks_exact(128)
            .find(|e| e[56..56 + name.len()] == name[..] && e[56 + name.len()..58 + name.len()] == [0, 0])
            .ok_or(String::from("no userdata partition"))?;
        let (first, last) = (number(e, 32), number(e, 40));
        if last < first || last >= 1 << 32 {
            return Err(String::from("the userdata partition is not as expected"));
        }
        Ok(Userdata { start: first, blocks: last - first + 1 })
    }))
}

impl Userdata {
    /// Its size in bytes.
    pub fn len(&self) -> u64 {
        self.blocks * BLOCK as u64
    }

    /// The first block for `len` bytes from `offset`, if they are inside.
    fn check(&self, offset: u64, len: usize) -> Result<u32, String> {
        if offset % BLOCK as u64 != 0 || offset + len as u64 > self.len() {
            return Err(String::from("outside of the userdata partition"));
        }
        Ok((self.start + offset / BLOCK as u64) as u32)
    }

    /// Reads `out.len()` bytes from `offset` (anywhere), through our buffer:
    /// for small pieces.
    pub fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), String> {
        let mut skip = (offset % BLOCK as u64) as usize;
        let mut first = offset - skip as u64;
        let mut done = 0;
        while done < out.len() {
            let blocks = (skip + out.len() - done).div_ceil(BLOCK).min(MOST);
            let at = self.check(first, blocks * BLOCK)?;
            let got = controller(|u| u.read_from(0, at, blocks))?;
            let n = (got.len() - skip).min(out.len() - done);
            out[done..done + n].copy_from_slice(&got[skip..skip + n]);
            done += n;
            first += (blocks * BLOCK) as u64;
            skip = 0;
        }
        Ok(())
    }

    /// Writes whole blocks at `offset` (a block boundary). The partition
    /// holds a model's file from its start, and nothing else of value:
    /// the caller writes behind the file.
    pub fn write(&self, offset: u64, data: &[u8]) -> Result<(), String> {
        if data.len() % BLOCK != 0 {
            return Err(String::from("not whole blocks"));
        }
        let first = self.check(offset, data.len())?;
        controller(|u| {
            for (i, piece) in data.chunks(MOST * BLOCK).enumerate() {
                let a = (first + (i * MOST) as u32).to_be_bytes();
                u.put(DATA, piece);
                let n = (piece.len() / BLOCK) as u8;
                u.request(0, &[0x2A, 8, a[0], a[1], a[2], a[3], 0, 0, n, 0], Way::Out, piece.len())?;
            }
            u.request(0, &[0x35], Way::None, 0)
        })
    }

    /// Reads `len` bytes (whole blocks) from `offset` (a block boundary)
    /// straight into memory at `to`: for big pieces. `each(bytes so far)`
    /// is called between the requests (to show progress).
    ///
    /// # Safety
    /// `to..to + len` must be memory that nothing else uses (`boot::spare`).
    pub unsafe fn read_into(&self, offset: u64, to: usize, len: usize, each: &mut dyn FnMut(usize)) -> Result<(), String> {
        if len % BLOCK != 0 {
            return Err(String::from("not whole blocks"));
        }
        let mut done = 0;
        while done < len {
            let n = (len - done).min(MOST_DIRECT * BLOCK);
            let at = self.check(offset + done as u64, n)?;
            controller(|u| u.read_direct(0, at, n / BLOCK, to + done))?;
            done += n;
            each(done);
        }
        Ok(())
    }
}

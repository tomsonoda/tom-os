//! The touch screen of the Nothing Phone (3a): a FocalTech controller
//! (FT3683G or FT3681) behind an SPI bus of the phone's Qualcomm chip
//! (SM7635, "volcano").
//!
//! Nothing here can be tried in QEMU, and the phone has no serial port, so
//! when something does not work `start` returns a line of text saying how
//! far it got; the kernel shows it on the home screen.
//!
//! What it relies on comes from the phone's own device tree and from the
//! Linux drivers for these parts (spi-geni-qcom, pinctrl-milos, gcc-milos,
//! rpmh-rsc, cmd-db, and Nothing's focaltech driver):
//!
//! - the controller is chip 0 on the bus of serial engine 0 (pins 0-3),
//!   its reset line is pin 20 and its "there is news" line pin 19 (low
//!   when there is);
//! - it is powered by two supplies of the power management chip, "ldob22"
//!   (3.3 V) and "ldob11" (1.8 V), which only the power controller (RPMh)
//!   may switch: a request is a (register, value) pair written into one of
//!   its command slots;
//! - the firmware has closed the serial engine's queues to the CPU: bytes
//!   go in and out through the chip's DMA engine for serial engines
//!   ("GSI"), which is given lists of things to do in memory and reports
//!   in another list;
//! - every exchange with the controller is one SPI transfer: the register,
//!   a flag byte, the length, three bytes of nothing, the data and, when
//!   reading, a checksum.

use alloc::alloc::{Layout, alloc_zeroed};
use alloc::format;
use alloc::string::String;
use core::arch::asm;
use core::fmt::Write;

use super::mmio::Registers;
use super::{boot, fdt};
use crate::cpu;
use crate::rt::KCell;

// Where the parts are on this chip.
const CLOCKS: usize = 0x10_0000;
const ENGINE: usize = 0xA8_0000;
/// the DMA engine for the serial engines: the registers of the part of it
/// used here (number 1 of those the main CPUs' system may use), placed so
/// that the offsets are those of Linux's driver (gpi.c)
const DMA: usize = 0xA0_0000 - 0x1_0000 + 0x4000;
/// the unit that decides which memory devices may reach (an ARM SMMU),
/// and the number the DMA engine goes by there
const GATE: usize = 0x1500_0000;
const DMA_STREAM: u32 = 0x576;
/// ... and the number the serial engines go by: the DMA engine reads its
/// lists itself, but has the serial engine move the bytes of a transfer
const ENGINE_STREAM: u32 = 0x563;
const PINS: usize = 0xF10_0000;
/// the power controller's command slots that belong to the main CPUs' system
const POWER: usize = 0x17A2_0000;
const POWER_SLOTS: usize = 0xD00;
/// the list of what the power controller can switch, left in memory by the firmware
const POWER_LIST: usize = 0x81C6_0000;

const PIN_NEWS: usize = 19;
const PIN_RESET: usize = 20;

fn wait_ms(ms: u64) {
    let end = cpu::time_ms() + ms;
    while cpu::time_ms() < end {
        core::hint::spin_loop();
    }
}

/// Waits until `done()` holds, `ms` at most (and at least a few thousand
/// tries, should the clock not move).
fn wait_for(ms: u64, mut done: impl FnMut() -> bool) -> bool {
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

// ---------------------------------------------------------------- clocks

/// Switches on the clocks of serial engine 0; returns two registers for
/// the report.
fn clocks_on() -> (u32, u32) {
    // SAFETY: the clock controller's registers
    let clocks = unsafe { Registers::new(CLOCKS) };
    // the bus clocks of the group of engines, and engine 0's own
    clocks.write32(0x52008, clocks.read32(0x52008) | 0x1F << 18);
    // Engine 0's clock source. Where the firmware has set up a table of
    // frequencies for the engine to choose from, it is left alone;
    // otherwise it is taken straight from the 19.2 MHz crystal.
    let table = clocks.read32(0x18010 + 0x14);
    if table & 1 == 0 {
        clocks.write32(0x18014, 0);
        clocks.write32(0x18010, clocks.read32(0x18010) | 1);
        wait_for(10, || clocks.read32(0x18010) & 1 == 0);
    }
    wait_ms(1);
    (clocks.read32(0x18010), table)
}

// ------------------------------------------------------------------ pins

fn pin(n: usize) -> Registers {
    // SAFETY: the pin controller's registers for pin `n`
    unsafe { Registers::new(PINS + 0x1000 * n) }
}

fn pins_setup() {
    for n in 0..4 {
        pin(n).write32(0, 1 << 2 | 2 << 6); // the serial engine's, 6 mA, no pull
    }
    pin(PIN_NEWS).write32(0, 3); // an input, pulled up
    pin(PIN_RESET).write32(4, 0); // low: in reset
    pin(PIN_RESET).write32(0, 1 << 9); // an output
}

fn reset(high: bool) {
    pin(PIN_RESET).write32(4, if high { 2 } else { 0 });
}

fn news() -> bool {
    pin(PIN_NEWS).read32(4) & 1 == 0
}

// ------------------------------------------------------------------- SPI

const M_CMD0: usize = 0x600;
const M_CMD_CTRL: usize = 0x604;
const M_IRQ_STATUS: usize = 0x610;
const M_IRQ_EN: usize = 0x614;
const M_IRQ_CLEAR: usize = 0x618;
const S_IRQ_EN: usize = 0x644;
const S_IRQ_CLEAR: usize = 0x648;
const TX_FIFO: usize = 0x700;
const RX_FIFO: usize = 0x780;
const TX_FIFO_STATUS: usize = 0x800;
const RX_FIFO_STATUS: usize = 0x804;
const TX_WATERMARK: usize = 0x80C;

const DONE: u32 = 1;

struct Spi {
    engine: Registers,
    /// how many 4-byte words its queues hold
    depth: u32,
    /// of the last transfer, for the report: the engine's status when it
    /// ended, and how many bytes came back
    status: u32,
    received: usize,
    /// the DMA engine, where the engine's queues are closed to the CPU
    dma: Option<Dma>,
    /// connect output to input inside the chip (a test)
    loopback: bool,
}

impl Spi {
    /// Sets up the engine (its clocks must be on); Err(why not) if that
    /// is not possible.
    fn start() -> Result<Spi, String> {
        // SAFETY: the serial engine's registers
        let e = unsafe { Registers::new(ENGINE) };
        let firmware = e.read32(0x68);
        if firmware >> 8 & 0xFF != 1 {
            return Err(format!("the bus is not SPI (fw {firmware:#x})"));
        }
        // has the firmware given the engine's queues to the DMA engine?
        let closed = e.read32(0x64) & 1 != 0;
        let depth = match e.read32(0xE24) >> 16 & 0x3F {
            0 => 16,
            d => d.max(4),
        };
        // as Linux's geni_se_init: nothing pending, clocks gated
        // automatically, queues (not DMA), interrupts reported
        e.write32(0xE18, 0);
        e.write32(M_IRQ_CLEAR, !0);
        e.write32(S_IRQ_CLEAR, !0);
        e.write32(0xC44, !0);
        e.write32(0xD44, !0);
        e.write32(0xE1C, !0);
        e.write32(0x28, e.read32(0x28) | 0x7F);
        e.write32(0xE30, e.read32(0xE30) | 0xF);
        e.write32(0x24, 0x7F);
        e.write32(0x20, 1);
        e.write32(0xE1C, e.read32(0xE1C) | 0xF);
        e.write32(0x258, e.read32(0x258) & !1);
        e.write32(0xE18, 0);
        e.write32(0x810, depth - 3);
        e.write32(0x814, depth - 2);
        let common = 0x7E | 0xF << 22 | 3 << 28;
        e.write32(M_IRQ_EN, e.read32(M_IRQ_EN) | common | DONE | 1 << 26 | 1 << 27 | 1 << 30);
        e.write32(S_IRQ_EN, e.read32(S_IRQ_EN) | 0x3E | 0x1F << 9 | 3 << 24);
        // SPI mode 0, chip 0, the chip select handled by the engine
        e.write32(0x22C, 0);
        e.write32(0x250, 0);
        e.write32(0x224, 0);
        e.write32(0x230, 0);
        e.write32(0x24C, 0);
        e.write32(0x25C, e.read32(0x25C) & !2);
        // bytes of 8 bits, first bit first, four to a queue word
        e.write32(0x260, 0x7F8FE);
        e.write32(0x264, 0xFFEFE);
        e.write32(0x284, 0x7F8FE);
        e.write32(0x288, 0xFFEFE);
        e.write32(0x254, 0);
        e.write32(0x268, 8 - 4);
        // an eighth of the first clock on offer: 2.4 MHz from the crystal,
        // about 1 MHz from the firmware's table
        e.write32(0x7C, 0);
        e.write32(0x48, 8 << 4 | 1);
        let mut dma = None;
        if closed {
            dma = Some(Dma::start()?);
            // as Linux's geni_se_select_gpi_mode: no interrupts of its
            // own, everything reported to the DMA engine
            e.write32(0xE18, 0);
            e.write32(M_IRQ_CLEAR, !0);
            e.write32(S_IRQ_CLEAR, !0);
            e.write32(0xC44, !0);
            e.write32(0xD44, !0);
            e.write32(0xE1C, 0);
            e.write32(M_IRQ_EN, e.read32(M_IRQ_EN) & !(DONE | 1 << 26 | 1 << 27 | 1 << 30));
            e.write32(0x258, 1);
            e.write32(0xE18, e.read32(0xE18) | 0xF);
        }
        Ok(Spi { engine: e, depth, status: 0, received: 0, dma, loopback: false })
    }

    /// One transfer: sends `tx` while receiving as many bytes into `rx`.
    fn transfer(&mut self, tx: &[u8], rx: &mut [u8]) -> bool {
        let e = self.engine;
        let len = tx.len().min(rx.len());
        if let Some(dma) = &mut self.dma {
            let done = dma.transfer(&tx[..len], &mut rx[..len], self.loopback);
            (self.status, self.received) = (e.read32(M_IRQ_STATUS), if done { len } else { 0 });
            return done;
        }
        if e.read32(0x40) & 1 != 0 {
            // a command that never ended is in the way: abort it
            e.write32(M_CMD_CTRL, 1 << 1);
            wait_for(10, || e.read32(M_IRQ_STATUS) & 1 << 5 != 0);
        }
        e.write32(M_IRQ_CLEAR, !0);
        e.write32(0x26C, len as u32);
        e.write32(0x270, len as u32);
        e.write32(M_CMD0, 3 << 27); // send and receive
        e.write32(TX_WATERMARK, 1);
        let (mut sent, mut received) = (0, 0);
        let mut take = |received: &mut usize| {
            let mut words = e.read32(RX_FIFO_STATUS) & 0x1FF_FFFF;
            while words > 0 {
                let word = e.read32(RX_FIFO).to_le_bytes();
                let n = (len - *received).min(4);
                rx[*received..*received + n].copy_from_slice(&word[..n]);
                *received += n;
                words -= 1;
            }
        };
        let finished = wait_for(50, || {
            while sent < len && e.read32(TX_FIFO_STATUS) & 0xFFF_FFFF < self.depth - 1 {
                let mut word = [0u8; 4];
                let n = (len - sent).min(4);
                word[..n].copy_from_slice(&tx[sent..sent + n]);
                e.write32(TX_FIFO, u32::from_le_bytes(word));
                sent += n;
            }
            if sent == len {
                e.write32(TX_WATERMARK, 0);
            }
            let done = e.read32(M_IRQ_STATUS) & DONE != 0;
            take(&mut received);
            done
        });
        e.write32(TX_WATERMARK, 0);
        if !finished {
            e.write32(M_CMD_CTRL, 1 << 2); // cancel
            wait_for(10, || e.read32(M_IRQ_STATUS) & (DONE | 1 << 4) != 0);
            take(&mut received);
        }
        (self.status, self.received) = (e.read32(M_IRQ_STATUS), received);
        e.write32(M_IRQ_CLEAR, !0);
        finished && received == len
    }

    /// Does what the engine sends come back when its output is connected
    /// to its input inside the chip? (A test of everything but the wires.)
    fn loops_back(&mut self) -> bool {
        let (sent, mut back) = ([0xA5, 0x5A, 0x3C, 0xC3, 0x12, 0x00, 0xFF], [0u8; 7]);
        self.loopback = true;
        if self.dma.is_none() {
            self.engine.write32(0x22C, 1);
        }
        let done = self.transfer(&sent, &mut back);
        if self.dma.is_none() {
            self.engine.write32(0x22C, 0);
        }
        self.loopback = false;
        done && sent == back
    }
}

// ------------------------------------------------------- the DMA engine
// It works through three rings of 16-byte entries in memory: what to send
// (channel 0), where to put what is received (channel 1), and its reports
// (events). Writing the address after the last entry to a "doorbell"
// register sets it going.

const RING: usize = 1024;
const EVENTS: usize = 2048;
// where things are in the memory shared with the engine
const TX_RING: usize = 0;
const RX_RING: usize = 1024;
const EVENT_RING: usize = 2048;
const TX_DATA: usize = 4096;
const RX_DATA: usize = 4096 + 512;
/// three pages of translation tables for the unit in front of memory
const TABLES: usize = 8192;
const SHARED: usize = 8192 + 3 * 4096;
/// the address the engine knows the shared memory by (where Android puts
/// such memory for it, too)
const ENGINE_ADDRESS: usize = 0x10_0000;

/// Writes what the caches hold of `addr..addr + len` to memory and makes
/// them forget it: the DMA engine reads and writes memory itself.
fn flush(addr: usize, len: usize) {
    let mut line = addr & !63;
    while line < addr + len {
        // SAFETY: cleans and drops a cache line; changes no data
        unsafe { asm!("dc civac, {}", in(reg) line, options(nostack, preserves_flags)) };
        line += 64;
    }
    // SAFETY: waits for the above
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

/// Memory below 4 GiB for the DMA engine, which cannot reach higher (as
/// far as has been seen: with memory above, it read nothing, or the phone
/// restarted), while the heap is wherever most memory is. The boot loader
/// keeps a region for its screen that is larger than the screen needs:
/// the first 2 MiB boundary after the pixels, if that is inside the
/// region and not in the heap.
fn low_memory() -> Option<usize> {
    const PIECE: usize = 2 << 20;
    let fb = boot::framebuffer()?;
    let (region, size) = fdt::tree()?.named("splash_region")?.reg(0)?;
    let block = (fb.base + fb.stride * fb.height).div_ceil(PIECE) * PIECE;
    let (heap, heap_size) = boot::heap();
    let inside = fb.base >= region && block + SHARED <= region + size && block + SHARED <= 1 << 32;
    let in_heap = block < heap + heap_size && heap < block + SHARED;
    (inside && !in_heap).then_some(block)
}

struct Dma {
    r: Registers,
    /// the shared memory, and whether it is in the heap (and so behind
    /// the caches)
    block: usize,
    cached: bool,
    /// the address the engine uses for the shared memory
    io: usize,
    /// where the next entries go in the two channels' rings, the next
    /// event to read, and the last event the engine may write
    tx_at: usize,
    rx_at: usize,
    event_at: usize,
    event_end: usize,
    /// of the first transfer that failed, for the report
    stuck: Option<String>,
    /// how memory was opened to the engine, for the report, and the
    /// address of the registers of the translation it goes through (0 if none)
    gate: String,
    bank: usize,
    /// the events' first register after they were allocated and after
    /// they were set up, for the report
    events: (u32, u32),
}

/// Lets the DMA engine reach the shared memory at `block`: the unit
/// between devices and memory (an ARM SMMU) turns away devices it has no
/// entry for, and the firmware then restarts the phone. As Linux and
/// Android do on this chip: an entry sends the engine to a translation of
/// its own, whose tables (in the shared memory, at TABLES) map the pages
/// of the shared memory at ENGINE_ADDRESS and nothing else. (An entry
/// that says "let through" is refused by the firmware, and one that sends
/// it to a translation that is off made the engine's first read hang.)
/// Returns what it did, for the report, where the registers of that
/// translation are (0 if there is none), and the address the engine has
/// to use for the shared memory.
fn open_gate(block: usize, cached: bool) -> (String, usize, usize) {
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
    const STREAMS: [u32; 2] = [DMA_STREAM, ENGINE_STREAM];
    let (mut free, mut used) = ([None; STREAMS.len()], 0u128);
    for i in 0..groups {
        let (entry, action) = (g.read32(0x800 + 4 * i), g.read32(0xC00 + 4 * i));
        if entry >> 31 == 0 {
            if let Some(slot) = free.iter_mut().find(|f| f.is_none()) {
                *slot = Some(i);
            }
        } else if STREAMS.iter().any(|s| (entry ^ s) & !(entry >> 16) & 0x7FFF == 0) {
            // the firmware has an entry for one of them already: leave it
            let _ = write!(text, " has {i}:{entry:#x}:{action:#x}");
            return (text, 0, block);
        } else if action >> 16 & 3 == 0 {
            used |= 1 << (action & 0x7F);
        }
    }
    let (Some(_), Some(bank)) = (free[STREAMS.len() - 1], (0..banks.min(128)).find(|b| used >> b & 1 == 0)) else {
        text.push_str(" full");
        return (text, 0, block);
    };
    // The tables: three levels for addresses of 39 bits, 4 KiB pages. One
    // entry at each of the upper levels, then one for each shared page.
    let table = |n: usize| block + TABLES + 4096 * n;
    let set = |n: usize, index: usize, value: u64| {
        // SAFETY: inside the shared memory, aligned
        unsafe { ((table(n) + 8 * index) as *mut u64).write_volatile(value) };
    };
    set(0, ENGINE_ADDRESS >> 30, table(1) as u64 | 3);
    set(1, ENGINE_ADDRESS >> 21 & 0x1FF, table(2) as u64 | 3);
    for page in 0..TABLES / 4096 {
        // a page of memory: read and write, attributes 1 (cached),
        // shared between CPUs, accessed, not global
        let attributes = 3 | 1 << 2 | 1 << 6 | 3 << 8 | 1 << 10 | 1 << 11 | 1 << 54;
        set(2, (ENGINE_ADDRESS >> 12 & 0x1FF) + page, (block + 4096 * page) as u64 | attributes);
    }
    if cached {
        flush(block + TABLES, 3 * 4096);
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
    for (i, stream) in free.into_iter().flatten().zip(STREAMS) {
        g.write32(0xC00 + 4 * i, bank as u32);
        g.write32(0x800 + 4 * i, 1 << 31 | stream);
        let _ = write!(text, " {i}:{:#x}", g.read32(0xC00 + 4 * i));
    }
    (text, registers, ENGINE_ADDRESS)
}

impl Dma {
    /// The state of a channel or of the events, from its first register.
    fn state(&self, register: usize) -> u32 {
        self.r.read32(register) >> 20 & 0xF
    }

    /// Gives a command and waits until the state it leads to is reached.
    fn command(&self, register: usize, command: u32, context: usize, state: u32) -> Result<(), String> {
        let r = self.r;
        r.write32(register, command);
        let reached = wait_for(250, || self.state(context) == state);
        r.write32(0x230A0, r.read32(0x23090));
        r.write32(0x230A4, r.read32(0x23094));
        if reached {
            return Ok(());
        }
        Err(format!("dma command {command:#x}: state {:#x} error {:#x}", r.read32(context), r.read32(0x23200)))
    }

    /// Sets up the events and the two channels for serial engine 0 as an
    /// SPI bus, as Linux's gpi_ch_init does.
    fn start() -> Result<Dma, String> {
        let (block, cached) = match low_memory() {
            Some(block) => {
                for at in (0..SHARED).step_by(4) {
                    // SAFETY: memory nothing else uses (see `low_memory`)
                    unsafe { ((block + at) as *mut u32).write_volatile(0) };
                }
                (block, false)
            }
            None => {
                let layout = Layout::from_size_align(SHARED, 4096).map_err(|_| String::new())?;
                // SAFETY: the layout has a size
                (unsafe { alloc_zeroed(layout) } as usize, true)
            }
        };
        if block == 0 {
            return Err(String::from("no memory"));
        }
        // SAFETY: the DMA engine's registers
        let r = unsafe { Registers::new(DMA) };
        let mut dma = Dma { r, block, cached, io: block, tx_at: 0, rx_at: 0, event_at: 0, event_end: EVENTS - 16, stuck: None, gate: String::new(), bank: 0, events: (0, 0) };
        dma.flush(block, SHARED);
        let bus = bus_on();
        (dma.gate, dma.bank, dma.io) = open_gate(block, cached);
        dma.gate = format!("{bus} {}", dma.gate);
        let io = dma.io;
        // its interrupts (never taken here: the registers are looked at)
        r.write32(0x23088, 0x4F);
        r.write32(0x230B8, 1);
        r.write32(0x23098, 3);
        r.write32(0x2309C, 1);
        r.write32(0x23108, 0xF);
        r.write32(0x23120, 0xF);
        r.write32(0x23188, 0);
        r.write32(0x2318C, 0);
        r.write32(0x23400, 0);
        r.write32(0x23404, 0);
        r.write32(0x23180, 1);
        r.write32(0x23200, 0);
        // the events: allocate, then say where the ring is
        const EVENT_STATE: usize = 0x21000;
        if dma.state(EVENT_STATE) != 1 {
            dma.command(0x23010, 0, EVENT_STATE, 1)?;
        }
        let ring = (io + EVENT_RING) as u64;
        dma.events.0 = r.read32(EVENT_STATE);
        r.write32(EVENT_STATE, 16 << 24 | 1 << 16 | 2);
        r.write32(EVENT_STATE + 0x04, EVENTS as u32);
        r.write32(EVENT_STATE + 0x08, ring as u32);
        r.write32(EVENT_STATE + 0x0C, (ring >> 32) as u32);
        r.write32(0x22100 + 4, (ring >> 32) as u32);
        r.write32(EVENT_STATE + 0x20, 0);
        r.write32(EVENT_STATE + 0x28, 0);
        r.write32(EVENT_STATE + 0x2C, 0);
        r.write32(EVENT_STATE + 0x30, 0);
        r.write32(EVENT_STATE + 0x34, 0);
        r.write32(0x22100, (ring + dma.event_end as u64) as u32);
        dma.events.1 = r.read32(EVENT_STATE);
        // the channels: 0 sends, 1 receives
        for k in 0..2usize {
            let (context, ring) = (0x20000 + 0x80 * k, (io + [TX_RING, RX_RING][k]) as u64);
            if dma.state(context) != 0 {
                dma.command(0x23008, 9 << 24 | k as u32, context, 1)?; // reset
            } else {
                dma.command(0x23008, k as u32, context, 1)?; // allocate
            }
            r.write32(context, 16 << 24 | ((k == 0) as u32) << 3 | 2);
            r.write32(context + 0x04, RING as u32);
            r.write32(context + 0x08, ring as u32);
            r.write32(context + 0x0C, (ring >> 32) as u32);
            r.write32(0x22000 + 8 * k + 4, (ring >> 32) as u32);
            // its partner, SPI (1), serial engine 0
            r.write32(context + 0x60, ((1 - k) as u32) << 16 | 1 << 4);
            r.write32(context + 0x64, 0);
            r.write32(context + 0x68, 0);
            r.write32(context + 0x6C, 0);
            r.write32(context + 0x5C, 1);
        }
        for k in 0..2usize {
            dma.command(0x23008, 1 << 24 | k as u32, 0x20000 + 0x80 * k, 2)?; // start
        }
        Ok(dma)
    }

    /// See `flush`; nothing to do for memory that is not behind the caches.
    fn flush(&self, addr: usize, len: usize) {
        if self.cached {
            flush(addr, len);
        }
    }

    fn put(&self, ring: usize, at: &mut usize, entry: [u32; 4]) {
        for (i, word) in entry.into_iter().enumerate() {
            // SAFETY: inside the shared memory, aligned
            unsafe { ((self.block + ring + *at + 4 * i) as *mut u32).write_volatile(word) };
        }
        *at = (*at + 16) % RING;
    }

    /// One SPI transfer of up to 256 bytes each way.
    fn transfer(&mut self, tx: &[u8], rx: &mut [u8], loopback: bool) -> bool {
        let (r, block, io, len) = (self.r, self.block, self.io, tx.len().min(256));
        for (i, &b) in tx[..len].iter().enumerate() {
            // SAFETY: the shared memory holds 512 bytes at TX_DATA
            unsafe { ((block + TX_DATA + i) as *mut u8).write_volatile(b) };
        }
        let (to, from) = ((io + TX_DATA) as u64, (io + RX_DATA) as u64);
        // where to put what comes in
        let mut at = self.rx_at;
        self.put(RX_RING, &mut at, [from as u32, (from >> 32) as u32, len as u32, 0x10 << 16]);
        self.rx_at = at;
        // the bus's settings (bytes of 8 bits, packed four to a word,
        // mode 0, an eighth of the first clock on offer), "go" (send and
        // receive, chip 0), and what to send
        let mut at = self.tx_at;
        self.put(TX_RING, &mut at, [4 | (loopback as u32) << 8 | 3 << 24, 0, 8, 0x22 << 16 | 1]);
        self.put(TX_RING, &mut at, [3, 0, len as u32, 0x20 << 16 | 1 | 1 << 11]);
        self.put(TX_RING, &mut at, [to as u32, (to >> 32) as u32, len as u32, 0x10 << 16 | 1 << 9]);
        self.tx_at = at;
        self.flush(block, SHARED);
        r.write32(0x22000, (io + TX_RING + self.tx_at) as u32);
        r.write32(0x22000 + 8, (io + RX_RING + self.rx_at) as u32);
        // wait for the report that the sending channel has finished
        let (mut done, mut failed, mut last) = (false, false, (0u32, 0u32));
        wait_for(50, || {
            let written = (r.read32(0x21010) as usize).wrapping_sub(io + EVENT_RING) % EVENTS;
            if written == self.event_at {
                return false;
            }
            self.flush(block + EVENT_RING, EVENTS);
            while self.event_at != written {
                // SAFETY: inside the shared memory, aligned
                let word = |i: usize| unsafe { ((block + EVENT_RING + self.event_at + 4 * i) as *const u32).read_volatile() };
                last = (word(2), word(3));
                // a transfer's end, on the sending channel
                if last.1 >> 16 & 0xFF == 0x22 && last.1 >> 24 == 0 {
                    (done, failed) = (true, last.0 >> 24 == 16);
                }
                self.event_at = (self.event_at + 16) % EVENTS;
                self.event_end = (self.event_end + 16) % EVENTS;
            }
            r.write32(0x22100, (io + EVENT_RING + self.event_end) as u32);
            r.write32(0x230C0, 1);
            done
        });
        if (!done || failed) && self.stuck.is_none() {
            // where the engine's pointers into a ring are, from the
            // start of the shared memory
            let at = |register: usize| r.read32(register).wrapping_sub(io as u32);
            // SAFETY: the registers of the translation the engine goes
            // through (or, without one, of the unit itself), and the unit's
            let (bank, gate) = unsafe { (Registers::new(if self.bank != 0 { self.bank } else { GATE }), Registers::new(GATE)) };
            self.stuck = Some(format!(
                "dma {} ev {:#x} {:#x} tx {:#x} {:x}/{:x} rx {:#x} {:x}/{:x} log {:#x} mem {:#x} fault {:#x} {:#x} {:#x} {:#x} {:#x}",
                if done { "error" } else { "silent" },
                last.0,
                last.1,
                r.read32(0x20000),
                at(0x20010),
                at(0x20018),
                r.read32(0x20080),
                at(0x20090),
                at(0x20098),
                r.read32(0x23200),
                block,
                // the translation's fault status and address, the unit's
                // fault status and what it says about it
                bank.read32(0x58),
                bank.read32(0x60),
                bank.read32(0x64),
                gate.read32(0x48),
                gate.read32(0x50),
            ));
        }
        if done && !failed {
            self.flush(block + RX_DATA, 512);
            for (i, b) in rx.iter_mut().take(len).enumerate() {
                // SAFETY: the shared memory holds 512 bytes at RX_DATA
                *b = unsafe { ((block + RX_DATA + i) as *const u8).read_volatile() };
            }
        }
        done && !failed
    }
}

// ----------------------------------------------------------------- power

/// The register of the supply `name` in the power controller's list.
fn supply(name: &[u8]) -> Option<u32> {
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
fn power_request(address: u32, value: u32) -> bool {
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

/// Asks for the buses between the DMA engine and memory to be clocked:
/// the firmware switches off those nobody has asked for, and a device
/// that then uses one hangs (and the phone restarts). The serial engines'
/// way to memory is the bus the power controller calls "SN3"; a request
/// says how much is wanted of it, here as much as can be said. Returns
/// what happened, for the report.
fn bus_on() -> String {
    const COMMIT: u32 = 1 << 30;
    const VALID: u32 = 1 << 29;
    let mut text = String::from("bus");
    for name in [&b"SN3"[..]] {
        let word = core::str::from_utf8(name).unwrap_or("?");
        let answer = match supply(name) {
            Some(address) if power_request(address, COMMIT | VALID | 0x3FFF << 14 | 0x3FFF) => "on",
            Some(_) => "no answer",
            None => "unknown",
        };
        let _ = write!(text, " {word}:{answer}");
    }
    text
}

/// Switches the controller's two supplies on; says what happened.
fn power_on(report: &mut String) {
    for (name, millivolts) in [(&b"ldob11"[..], 1800), (&b"ldob22"[..], 3300)] {
        let text = core::str::from_utf8(name).unwrap_or("?");
        let Some(address) = supply(name) else {
            let _ = write!(report, " {text}:unknown");
            continue;
        };
        // its voltage, then on, then full power
        let ok = power_request(address, millivolts) && power_request(address + 4, 1) && power_request(address + 8, 7);
        let _ = write!(report, " {text}:{}", if ok { "on" } else { "no answer" });
    }
}

// ------------------------------------------------------- the controller

const TOUCH_BYTES: usize = 84;

/// CRC "Kermit" with all bits set to begin with, as the controller computes it.
fn checksum(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { crc >> 1 ^ 0x8408 } else { crc >> 1 };
        }
    }
    crc
}

struct Touch {
    spi: Spi,
    /// what came back last, for the report
    last: [u8; 10],
    /// the screen's size in pixels
    size: (i32, i32),
    /// the finger: where it is or was, and whether it is down
    at: (i32, i32),
    down: bool,
    read_at: u64,
    /// when the finger was last reported down
    seen_at: u64,
}

impl Touch {
    /// Reads `out.len()` bytes from the controller's register `register`.
    fn read(&mut self, register: u8, out: &mut [u8]) -> bool {
        let n = out.len().min(TOUCH_BYTES);
        let total = 4 + 3 + n + 2;
        let (mut tx, mut rx) = ([0u8; TOUCH_BYTES + 9], [0u8; TOUCH_BYTES + 9]);
        tx[0] = register;
        tx[1] = 0x80 | 0x20; // read, with a checksum
        tx[2] = (n >> 8) as u8;
        tx[3] = n as u8;
        let done = self.spi.transfer(&tx[..total], &mut rx[..total]);
        self.last.copy_from_slice(&rx[..10]);
        let data = &rx[7..7 + n];
        let ok = done && rx[3] & 0xA0 == 0 && checksum(data) == u16::from_le_bytes([rx[7 + n], rx[8 + n]]);
        if ok {
            out[..n].copy_from_slice(data);
        }
        ok
    }

    /// Writes `value` to the controller's register `register`; true if the
    /// register then reads so.
    fn write(&mut self, register: u8, value: u8) -> bool {
        // the register, "write", the length, three bytes of nothing, the value
        let (tx, mut rx) = ([register, 0, 0, 1, 0, 0, 0, value], [0u8; 8]);
        let sent = self.spi.transfer(&tx, &mut rx) && rx[3] & 0xA0 == 0;
        wait_ms(1);
        let mut now = [0u8];
        sent && self.read(register, &mut now) && now[0] == value
    }

    /// The controller's two identity bytes, once it answers.
    fn identity(&mut self) -> Option<(u8, u8)> {
        for _ in 0..12 {
            let (mut high, mut low) = ([0u8], [0u8]);
            if self.read(0xA3, &mut high) && self.read(0x9F, &mut low) && high[0] != 0 && high[0] != 0xFF {
                return Some((high[0], low[0]));
            }
            wait_ms(40);
        }
        None
    }

    /// What the controller has to say about the first finger: where it is,
    /// in pixels, if it is down, None if it was lifted, and Err(0) if
    /// there is nothing new (the controller reports changes; asked again
    /// before the next one, it answers with no fingers at all). Err if the
    /// controller's answer says nothing either way: 1 if there was none
    /// (or a damaged one), 2 if it is not ready, 3 if it is of a kind not
    /// known here.
    fn finger(&mut self) -> Result<Option<(i32, i32)>, u8> {
        let mut lifted = false;
        let mut b = [0u8; TOUCH_BYTES];
        if !self.read(0x01, &mut b) {
            return Err(1);
        }
        if b[1..5] == [0xFF; 4] {
            return Err(2);
        }
        let count = (b[1] & 0x0F) as usize;
        // two formats: 6 bytes a finger, or 8 with finer positions
        let (first, each, fine) = match b[1] >> 4 {
            0 => (2, 6, false),
            2 => (4, 8, true),
            _ => return Err(3),
        };
        for p in b[first..].chunks_exact(each).take(if fine { count } else { 10 }) {
            if p[2] >> 4 >= 10 {
                break; // no more fingers
            }
            if p[0] >> 6 == 1 {
                lifted = true;
                continue;
            }
            let (mut x, mut y) = ((p[0] as i32 & 0x0F) << 8 | p[1] as i32, (p[2] as i32 & 0x0F) << 8 | p[3] as i32);
            if fine {
                (x, y) = ((x << 4 | p[4] as i32 >> 4) / 16, (y << 4 | p[4] as i32 & 0x0F) / 16);
            }
            return Ok(Some((x, y)));
        }
        if lifted { Ok(None) } else { Err(0) }
    }
}

static TOUCH: KCell<Option<Touch>> = KCell::new(None);

/// Does this machine have the touch screen this driver is for?
fn fitted() -> bool {
    fdt::tree().is_some_and(|t| t.compatible("focaltech,fts_ts").is_some() && t.compatible("qcom,volcano-pinctrl").is_some())
}

/// Is the touch screen working?
pub fn present() -> bool {
    TOUCH.with(|t| t.is_some())
}

/// Starts the touch screen of a screen of `size` pixels, if the machine
/// has one. Returns what to tell the user about it.
pub fn start(size: (i32, i32)) -> Option<String> {
    if !fitted() {
        return None;
    }
    let mut report = String::from("touch: ");
    let (clock, table) = clocks_on();
    pins_setup();
    let spi = match Spi::start() {
        Ok(spi) => spi,
        Err(why) => {
            let _ = write!(report, "{why} (clock {clock:#x}/{table:#x})");
            return Some(report);
        }
    };
    let mut touch = Touch { spi, last: [0; 10], size, at: (0, 0), down: false, read_at: 0, seen_at: 0 };
    // power (the boot loader leaves the controller without), then out of
    // reset, and time to start
    let mut power = String::from("power");
    reset(false);
    power_on(&mut power);
    wait_ms(10);
    reset(true);
    wait_ms(200);
    match touch.identity() {
        Some((high, low)) => {
            // A phone on a cable picks up noise from it: the controller
            // is told (its "charger mode") and then filters. Without
            // that, it sees a finger only now and then. The phone is on
            // a cable whenever it has just been started with fastboot.
            let filtering = touch.write(0x8B, 1);
            TOUCH.with(|t| *t = Some(touch));
            // nothing to tell when all is well (it is an FT3683G when
            // these are 56 and 72)
            let _ = (high, low);
            if filtering {
                return None;
            }
            report.push_str("no charger mode: it may see a finger only now and then on a cable");
        }
        None => {
            let _ = write!(report, "{power}, ");
            // what could be wrong: the engine (does it hear itself, what
            // did the first transfer that failed say), or the controller
            let looped = touch.spi.loops_back();
            let _ = write!(report, "no answer (loop {}", if looped { "ok" } else { "bad" });
            match touch.spi.dma.as_ref().map(|d| d.stuck.as_deref()) {
                Some(Some(stuck)) => {
                    let _ = write!(report, " {stuck}");
                }
                Some(None) => report.push_str(" dma ok"),
                None => {
                    let _ = write!(report, " queues st {:#x} n {}", touch.spi.status, touch.spi.received);
                }
            }
            let stuck = touch.spi.dma.as_ref().is_some_and(|d| d.stuck.is_some());
            if let Some(dma) = &touch.spi.dma {
                let _ = write!(report, " {}", dma.gate);
            }
            if !stuck {
                report.push_str(" got");
                for b in &touch.last[..8] {
                    let _ = write!(report, " {b:02x}");
                }
            }
            report.push(')');
        }
    }
    Some(report)
}

/// The finger's state if it has changed: its place on the screen, each
/// axis 0..65535, and whether it is down.
pub fn poll() -> Option<(i32, i32, bool)> {
    TOUCH.with(|slot| {
        let touch = slot.as_mut()?;
        // when the controller says there is news, and now and then anyway
        let now = cpu::time_ms();
        if !news() && now < touch.read_at + 10 {
            return None;
        }
        touch.read_at = now;
        let finger = touch.finger();
        let (at, down) = match finger {
            Ok(Some(at)) => {
                touch.seen_at = now;
                (at, true)
            }
            Ok(None) => (touch.at, false),
            // nothing new: it stays where it is, but not for long (a
            // finger that is down is reported again and again), in case
            // its lifting was missed
            Err(0) => (touch.at, touch.down && now < touch.seen_at + 200),
            Err(_) => return None,
        };
        if (at, down) == (touch.at, touch.down) {
            return None;
        }
        (touch.at, touch.down) = (at, down);
        let scaled = |v: i32, size: i32| (((v.clamp(0, size - 1) * 2 + 1) << 15) / size.max(1)).min(65535);
        Some((scaled(at.0, touch.size.0), scaled(at.1, touch.size.1), down))
    })
}

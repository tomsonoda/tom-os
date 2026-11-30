//! The network of the Nothing Phone (3a): its USB port, as a network card
//! (CDC Ethernet, "ECM") of the computer the phone is plugged into.
//! Computers know that kind of device without a driver.
//!
//! The USB controller is a Synopsys DWC3 (3.30a) in the Qualcomm chip. The
//! boot loader has just used it for fastboot and leaves it powered,
//! clocked, with its transceiver working, and stopped; this takes it from
//! there, at USB 2.0 speed, following Linux's dwc3 driver. It is polled.
//!
//! The controller reads and writes memory itself: the memory shared with
//! it is described at `SHARED`. A transfer is described by entries of 16
//! bytes ("TRBs"): address, length and status, and a control word whose
//! lowest bit says that the entry is the controller's. Endpoints have
//! "physical" numbers: 2 * number, + 1 for those that send to the computer.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

use super::fdt;
use super::mmio::Registers;
use super::qcom::{self, wait_for, wait_ms};
use crate::cpu;
use crate::dhcp;
use crate::net::Card;

const CLOCKS: usize = 0x10_0000;
const CONTROLLER: usize = 0xA60_0000;
/// Qualcomm's own registers around the controller
const WRAPPER: usize = CONTROLLER + 0xF_8800;
/// the number the controller goes by at the unit in front of memory, and
/// the address it knows the shared memory by
const STREAM: u32 = 0x40;
const ADDRESS: usize = 0x9000_0000;

// registers
const GSBUSCFG0: usize = 0xC100;
const GCTL: usize = 0xC110;
const GSTS: usize = 0xC118;
const GBUSERRADR: usize = 0xC130;
const GUSB2PHYCFG: usize = 0xC200;
const GTXFIFOSIZ: usize = 0xC300;
const GEVNTADRLO: usize = 0xC400;
const GEVNTADRHI: usize = 0xC404;
const GEVNTSIZ: usize = 0xC408;
const GEVNTCOUNT: usize = 0xC40C;
const DCFG: usize = 0xC700;
const DCTL: usize = 0xC704;
const DEVTEN: usize = 0xC708;
const DSTS: usize = 0xC70C;
const DALEPENA: usize = 0xC720;

// endpoint commands
const SET_CONFIG: u32 = 1;
const SET_RESOURCE: u32 = 2;
const SET_STALL: u32 = 4;
const CLEAR_STALL: u32 = 5;
const START_TRANSFER: u32 = 6;
const UPDATE_TRANSFER: u32 = 7;
const END_TRANSFER: u32 = 8;
const START_CONFIG: u32 = 9;

// TRB control bits and kinds
const HWO: u32 = 1;
const LST: u32 = 2;
const CSP: u32 = 8;
const ISP: u32 = 1 << 10;
const IOC: u32 = 1 << 11;
const NORMAL: u32 = 1 << 4;
const SETUP: u32 = 2 << 4;
const STATUS2: u32 = 3 << 4;
const STATUS3: u32 = 4 << 4;
const DATA: u32 = 5 << 4;
const LINK: u32 = 8 << 4;

// physical endpoints
const EP0_OUT: usize = 0;
const EP0_IN: usize = 1;
const RX: usize = 2;
const TX: usize = 3;
const NOTIFY: usize = 5;

// the shared memory: events, the control endpoint's TRB and buffers,
// rings of TRBs, the packets' buffers, translation tables
const EVENTS: usize = 0;
const EVENTS_SIZE: usize = 4096;
const EP0_TRB: usize = 0x1000;
const EP0_SETUP: usize = 0x1040;
const EP0_DATA: usize = 0x1100;
const EP0_DATA_SIZE: usize = 512;
const NOTIFY_TRB: usize = 0x1400;
const NOTIFY_DATA: usize = 0x1440;
const RX_RING: usize = 0x1800;
const TX_RING: usize = 0x1C00;
const RX_DATA: usize = 0x2000;
const BUFFERS: usize = 32;
const BUFFER: usize = 2048;
const TX_DATA: usize = RX_DATA + BUFFERS * BUFFER;
const SHARED: usize = TX_DATA + BUFFERS * BUFFER;
const TABLES_SIZE: usize = 3 * 4096;
/// where in the low memory (the touch screen's driver has the start)
const LOW_OFFSET: usize = 0x1_0000;

const OUR_MAC: [u8; 6] = [0x02, 0x74, 0x6F, 0x6D, 0x6F, 0x02];
/// the computer's end of the cable
const THEIR_MAC: &str = "02746F6D6F01";

/// The ways the controller may get to memory, tried in turn until one works.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Path {
    /// as the boot loader had it, if that translates nothing (this is what
    /// works on the phone)
    Plain,
    /// a translation of our own
    Own,
    /// the boot loader's translation, with our tables
    Theirs,
}

/// How long each gets: a computer says hello about a second after the cable
/// is in.
const PATIENCE_MS: u64 = 5000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Control {
    Setup,
    /// what the controller says next decides
    Data,
    Status,
}

struct Usb {
    r: Registers,
    block: usize,
    io: usize,
    ip: (u32, u32, u32),
    started: bool,
    /// why it does not work, if so
    broken: Option<String>,
    event_at: usize,
    control: Control,
    /// a request with a data part
    three_stage: bool,
    /// transfers of the control endpoints that are under way
    ep0_busy: [bool; 2],
    /// the index the controller gave the transfer of each endpoint
    index: [u32; 6],
    configured: bool,
    /// the data interface is in use, and the two rings have been started
    data_on: bool,
    rx_at: usize,
    tx_at: usize,
    tx_running: bool,
    // for /info
    gate: String,
    counts: Counts,
    last_setup: [u8; 8],
    path: Path,
    /// when the computer has to have said something
    deadline: u64,
    /// the boot loader's entry at the unit in front of memory, and its
    /// translation: registers 0 (control), 0x20, 0x24 (tables), 0x30
    theirs: Option<(usize, u32)>,
    their_bank: [u32; 4],
    /// the registers of the translation in use
    bank: usize,
    /// the translation of our own, once chosen
    own_bank: Option<usize>,
    /// how each way went
    tried: Vec<String>,
}

#[derive(Default)]
struct Counts {
    events: u32,
    resets: u32,
    connects: u32,
    setups: u32,
    stalls: u32,
    failed: u32,
    last_failed: u32,
    received: u32,
    sent: u32,
    dropped: u32,
}

fn barrier() {
    // SAFETY: waits for earlier writes to memory
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

static IS_CARD: AtomicBool = AtomicBool::new(false);

/// Is the USB port the network card?
pub fn is_card() -> bool {
    IS_CARD.load(Ordering::Relaxed)
}

/// The USB port as a network card, on the phone this is for.
pub fn card(ip: u32, peer: u32, mask: u32) -> Option<Box<dyn Card>> {
    let tree = fdt::tree()?;
    tree.compatible("qcom,dwc-usb3-msm")?;
    tree.compatible("qcom,volcano-pinctrl")?;
    if crate::mem::arg("usb").is_some_and(|v| v.starts_with('0')) {
        return None;
    }
    let block = qcom::low_memory(LOW_OFFSET, SHARED + TABLES_SIZE)?;
    // SAFETY: the controller's registers
    let r = unsafe { Registers::new(CONTROLLER) };
    IS_CARD.store(true, Ordering::Relaxed);
    Some(Box::new(Usb {
        r,
        block,
        io: ADDRESS,
        ip: (ip, peer, mask),
        started: false,
        broken: None,
        event_at: 0,
        control: Control::Setup,
        three_stage: false,
        ep0_busy: [false; 2],
        index: [0; 6],
        configured: false,
        data_on: false,
        rx_at: 0,
        tx_at: 0,
        tx_running: false,
        gate: String::new(),
        counts: Counts::default(),
        last_setup: [0; 8],
        path: Path::Plain,
        deadline: 0,
        theirs: None,
        their_bank: [0; 4],
        bank: 0,
        own_bank: None,
        tried: Vec::new(),
    }))
}

impl Usb {
    // ------------------------------------------------- the shared memory
    // (mapped as device registers: single aligned accesses)

    fn word(&self, at: usize) -> u32 {
        // SAFETY: inside the shared memory, aligned
        unsafe { ((self.block + at) as *const u32).read_volatile() }
    }

    fn set_word(&self, at: usize, v: u32) {
        // SAFETY: inside the shared memory, aligned
        unsafe { ((self.block + at) as *mut u32).write_volatile(v) };
    }

    fn put(&self, at: usize, bytes: &[u8]) {
        for (i, chunk) in bytes.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..chunk.len()].copy_from_slice(chunk);
            self.set_word(at + 4 * i, u32::from_le_bytes(w));
        }
    }

    fn trb(&self, at: usize, data: usize, len: usize, control: u32) {
        self.set_word(at, (self.io + data) as u32);
        self.set_word(at + 4, 0);
        self.set_word(at + 8, len as u32);
        barrier(); // the control word gives the entry to the controller
        self.set_word(at + 12, control);
        barrier();
    }

    // ------------------------------------------------------- the controller

    fn command(&mut self, ep: usize, command: u32, parameters: [u32; 3]) -> bool {
        let at = 0xC800 + 16 * ep;
        for (i, p) in parameters.into_iter().enumerate() {
            self.r.write32(at + 8 - 4 * i, p);
        }
        barrier();
        self.r.write32(at + 12, command | 1 << 10);
        let done = wait_for(5, || self.r.read32(at + 12) & 1 << 10 == 0);
        let answer = self.r.read32(at + 12);
        let ok = done && answer >> 12 & 0xF == 0;
        if command & 0xF == START_TRANSFER && ok {
            self.index[ep] = answer >> 16 & 0x7F;
        }
        if !ok {
            self.counts.failed += 1;
            self.counts.last_failed = (ep as u32) << 24 | (command & 0xF) << 16 | answer & 0xFFFF;
        }
        ok
    }

    fn start_transfer(&mut self, ep: usize, trb: usize) -> bool {
        self.command(ep, START_TRANSFER, [0, (self.io + trb) as u32, 0])
    }

    /// There are new entries in an endpoint's ring.
    fn update_transfer(&mut self, ep: usize) {
        barrier();
        self.r.write32(0xC800 + 16 * ep + 12, UPDATE_TRANSFER | self.index[ep] << 16);
    }

    fn end_transfer(&mut self, ep: usize) {
        self.r.write32(0xC800 + 16 * ep + 12, END_TRANSFER | 1 << 11 | self.index[ep] << 16 | 1 << 10);
        wait_for(2, || self.r.read32(0xC800 + 16 * ep + 12) & 1 << 10 == 0);
        wait_ms(1);
    }

    /// Configures an endpoint: kind (0 control, 2 bulk, 3 interrupt),
    /// packet size, interval.
    fn configure(&mut self, ep: usize, kind: u32, packet: u32, interval: u32, modify: bool) {
        let fifo = if ep & 1 != 0 { (ep as u32 >> 1) << 17 } else { 0 };
        let events = 1 << 8 | if kind == 0 { 1 << 10 } else { 1 << 9 };
        let p0 = kind << 1 | packet << 3 | fifo | if modify { 2 << 30 } else { 0 };
        self.command(ep, SET_CONFIG, [p0, events | (ep as u32) << 25 | interval << 16, 0]);
        if !modify {
            self.command(ep, SET_RESOURCE, [1, 0, 0]);
            self.r.write32(DALEPENA, self.r.read32(DALEPENA) | 1 << ep);
        }
    }

    /// Takes the controller from how the boot loader left it to being
    /// visible to the computer.
    fn start(&mut self) -> Result<(), String> {
        // SAFETY: the clock controller's registers
        let clocks = unsafe { Registers::new(CLOCKS) };
        let on = |register: usize| clocks.read32(register) >> 31 == 0;
        // without power or clocks, its registers must not be touched
        if clocks.read32(0x39004) >> 31 == 0 || ![0x39018, 0x39024, 0x39028, 0x3908C, 0x39090].into_iter().all(on) {
            return Err(String::from("no power or clock"));
        }
        let r = self.r;
        // stop it, should it be running
        if r.read32(DCTL) >> 31 != 0 {
            r.write32(DCTL, r.read32(DCTL) & !(1 << 31 | 0xF << 5));
            wait_for(500, || r.read32(DSTS) & 1 << 22 != 0);
        }
        if !self.tried.is_empty() {
            self.reset_core();
        }
        // reset the device part
        r.write32(DCTL, r.read32(DCTL) & !(1 << 31 | 0xF << 5) | 1 << 30);
        if !wait_for(100, || r.read32(DCTL) & 1 << 30 == 0) {
            return Err(format!("no reset ({:#x} {:#x})", r.read32(DCTL), r.read32(GSTS)));
        }
        wait_ms(2);
        // the memory shared with it (which the boot loader may have had in
        // the caches, and the controller looks there first)
        qcom::flush(self.block, SHARED + TABLES_SIZE);
        for at in (0..SHARED + TABLES_SIZE).step_by(4) {
            self.set_word(at, 0);
        }
        barrier();
        let bus = qcom::bus_on("SN2");
        let gate = self.open_gate()?;
        self.gate = format!("{bus} {gate}");
        // forget earlier trouble
        r.write32(GSTS, r.read32(GSTS) & 0x30);
        let events_before = self.trouble();
        // a device, with a cable (which the wrapper is told, not found out)
        r.write32(GCTL, r.read32(GCTL) & !(3 << 12) | 2 << 12);
        // SAFETY: the wrapper's registers
        let wrapper = unsafe { Registers::new(WRAPPER) };
        wrapper.write32(0x10, wrapper.read32(0x10) | 1 << 20 | 1 << 28);
        let _ = wrapper.read32(0x10);
        // the transceiver stays awake
        r.write32(GUSB2PHYCFG, r.read32(GUSB2PHYCFG) & !(1 << 6 | 1 << 8));
        // events
        r.write32(GEVNTADRLO, (self.io + EVENTS) as u32);
        r.write32(GEVNTADRHI, 0);
        r.write32(GEVNTSIZ, EVENTS_SIZE as u32);
        r.write32(GEVNTCOUNT, r.read32(GEVNTCOUNT) & 0xFFFC);
        self.event_at = 0;
        // USB 2.0 speed, no address, no link power management
        r.write32(DCFG, r.read32(DCFG) & !(7 | 0x7F << 3 | 1 << 22));
        // the control endpoint
        r.write32(DALEPENA, 0);
        self.command(EP0_OUT, START_CONFIG, [0; 3]);
        self.configure(EP0_OUT, 0, 64, 0, false);
        self.configure(EP0_IN, 0, 64, 0, false);
        self.setup();
        if self.counts.failed != 0 {
            return Err(String::from("command failed"));
        }
        // events: disconnected, reset, connected, trouble
        r.write32(DEVTEN, 1 | 1 << 1 | 1 << 2 | 1 << 9 | 1 << 11);
        // go
        let dctl = r.read32(DCTL) & !(0xF << 5 | 1 << 19 | 0xF << 9);
        r.write32(DCTL, dctl | 1 << 31);
        if !wait_for(100, || r.read32(DSTS) & 1 << 22 == 0) {
            return Err(String::from("does not run"));
        }
        self.gate += &format!(" | {events_before} | {}", self.trouble());
        self.deadline = cpu::time_ms() + PATIENCE_MS;
        Ok(())
    }

    /// Resets all of the controller, keeping its settings: it may be stuck
    /// with an access to memory that failed.
    fn reset_core(&mut self) {
        let r = self.r;
        let kept = [GSBUSCFG0, 0xC104, 0xC10C, 0xC11C, 0xC12C, GUSB2PHYCFG, 0xC2C0, 0xC630].map(|at| (at, r.read32(at)));
        let fifos: [u32; 16] = core::array::from_fn(|i| r.read32(GTXFIFOSIZ + 4 * i));
        let rx_fifo = r.read32(0xC380);
        let gctl = r.read32(GCTL);
        r.write32(GCTL, gctl | 1 << 11);
        wait_ms(10);
        r.write32(GCTL, gctl & !(1 << 11));
        wait_ms(10);
        for (at, value) in kept {
            r.write32(at, value);
        }
        for (i, value) in fifos.into_iter().enumerate() {
            r.write32(GTXFIFOSIZ + 4 * i, value);
        }
        r.write32(0xC380, rx_fifo);
    }

    /// Did the boot loader let the controller's accesses through as they are?
    fn plain(&self) -> bool {
        self.theirs.is_some_and(|t| t.1 >> 16 & 3 == 0) && self.their_bank[0] & 1 == 0
    }

    /// Lets the controller reach the shared memory, in the way that is to be
    /// tried.
    fn open_gate(&mut self) -> Result<String, String> {
        if self.theirs.is_none() {
            self.theirs = qcom::gate_entry(STREAM);
            if let Some((_, action)) = self.theirs.filter(|t| t.1 >> 16 & 3 == 0) {
                // SAFETY: the registers of a translation
                let t = unsafe { Registers::new(qcom::gate_bank((action & 0x7F) as usize)) };
                self.their_bank = [0, 0x20, 0x24, 0x30].map(|at| t.read32(at));
            }
        }
        if self.path == Path::Plain && !self.plain() {
            self.path = Path::Own;
        }
        let bank = match (self.path, self.theirs) {
            (Path::Own, _) => self.own_bank,
            (Path::Plain, Some((index, action))) => {
                qcom::set_gate_entry(index, action);
                self.bank = qcom::gate_bank((action & 0x7F) as usize);
                self.io = self.block;
                return Ok(String::from("plain"));
            }
            (_, Some((_, action))) => Some((action & 0x7F) as usize),
            (_, None) => return Err(String::from("no entry")),
        };
        let (text, registers, io) = qcom::open_gate(&qcom::Window {
            streams: &[STREAM],
            block: self.block,
            size: SHARED,
            tables: self.block + SHARED,
            address: ADDRESS,
            cached: false,
            take: true,
            bank,
        });
        if registers == 0 {
            return Err(format!("no way to memory {text}"));
        }
        (self.bank, self.io) = (registers, io);
        if self.path == Path::Own {
            self.own_bank = qcom::gate_entry(STREAM).map(|e| (e.1 & 0x7F) as usize);
        }
        Ok(text)
    }

    /// What has gone wrong between the controller and memory: the
    /// controller's error flags and address, the faults of its translation
    /// (what, where, how) and those of the unit as a whole.
    fn trouble(&self) -> String {
        // SAFETY: the registers of a translation, and of the unit
        let (t, g) = unsafe { (Registers::new(self.bank), Registers::new(qcom::GATE)) };
        format!(
            "{:x} {:x}/{:x} F {:x} {:x} {:x} G {:x} {:x}",
            self.r.read32(GSTS) & 0xFF,
            self.r.read32(GBUSERRADR),
            self.r.read32(GBUSERRADR + 4),
            t.read32(0x58),
            t.read32(0x60),
            t.read32(0x68),
            g.read32(0x48),
            g.read32(0x54)
        )
    }

    /// Nothing has come from the computer, not even the event that it is
    /// there: try another way to memory.
    fn next_path(&mut self) {
        if self.tried.len() < 4 {
            let note = format!("{:?} {} cnt {:x} dsts {:x}", self.path, self.trouble(), self.r.read32(GEVNTCOUNT), self.r.read32(DSTS));
            self.tried.push(note);
        }
        self.path = match self.path {
            Path::Plain => Path::Own,
            Path::Own if self.theirs.is_some() => Path::Theirs,
            _ if self.plain() => Path::Plain,
            _ => Path::Own,
        };
        (self.ep0_busy, self.control) = ([false; 2], Control::Setup);
        (self.counts.failed, self.data_on, self.configured) = (0, false, false);
        self.broken = self.start().err();
        if self.broken.is_some() && self.tried.len() < 4 {
            let why = format!("{:?}: {}", self.path, self.broken.as_deref().unwrap_or(""));
            self.tried.push(why);
        }
        self.deadline = cpu::time_ms() + PATIENCE_MS;
    }

    // ------------------------------------------------ the control endpoint

    /// Waits for the next request.
    fn setup(&mut self) {
        self.control = Control::Setup;
        if !self.ep0_busy[0] {
            self.trb(EP0_TRB, EP0_SETUP, 8, SETUP | HWO | LST | IOC | ISP);
            self.ep0_busy[0] = self.start_transfer(EP0_OUT, EP0_TRB);
        }
    }

    fn stall(&mut self) {
        self.counts.stalls += 1;
        self.command(EP0_OUT, SET_STALL, [0; 3]);
        // (that ends what the control endpoint was doing)
        self.ep0_busy = [false; 2];
        self.setup();
    }

    /// Answers a request with data (as much as was asked for).
    fn reply(&mut self, data: &[u8], asked: usize) {
        let data = &data[..data.len().min(asked).min(EP0_DATA_SIZE)];
        self.put(EP0_DATA, data);
        self.trb(EP0_TRB, EP0_DATA, data.len(), DATA | HWO | LST | IOC | ISP);
        self.control = Control::Data;
        self.ep0_busy[1] = self.start_transfer(EP0_IN, EP0_TRB);
    }

    fn request(&mut self) {
        self.counts.setups += 1;
        let mut s = [0u8; 8];
        s[..4].copy_from_slice(&self.word(EP0_SETUP).to_le_bytes());
        s[4..].copy_from_slice(&self.word(EP0_SETUP + 4).to_le_bytes());
        self.last_setup = s;
        let value = u16::from_le_bytes([s[2], s[3]]);
        let index = u16::from_le_bytes([s[4], s[5]]);
        let len = u16::from_le_bytes([s[6], s[7]]) as usize;
        self.three_stage = len != 0;
        match (s[0], s[1]) {
            (0x80, 6) => match descriptor((value >> 8) as u8, value as u8) {
                Some(d) => self.reply(&d, len),
                None => self.stall(),
            },
            (0x80, 8) => self.reply(&[self.configured as u8], len),
            (0x80..=0x82, 0) => self.reply(&[0, 0], len), // status
            (0x81, 10) => self.reply(&[(index == 1 && self.data_on) as u8], len),
            (0x00, 5) => {
                // the address (used from the end of this request on)
                let dcfg = self.r.read32(DCFG) & !(0x7F << 3);
                self.r.write32(DCFG, dcfg | (value as u32 & 0x7F) << 3);
                self.acknowledge();
            }
            (0x00, 9) if value <= 1 => {
                self.stop_data();
                self.configured = value == 1;
                // (only the control endpoint stays as it is)
                self.r.write32(DALEPENA, self.r.read32(DALEPENA) & 3);
                if self.configured {
                    self.command(EP0_OUT, START_CONFIG | 2 << 16, [0; 3]);
                    self.configure(RX, 2, 512, 0, false);
                    self.configure(TX, 2, 512, 0, false);
                    self.configure(NOTIFY, 3, 16, 8, false);
                }
                self.acknowledge();
            }
            (0x01, 11) if index <= 1 => {
                if index == 1 {
                    self.stop_data();
                    if value == 1 && self.configured {
                        self.start_data();
                    }
                }
                self.acknowledge();
            }
            (0x02, 1) => {
                let ep = (index as usize & 0xF) * 2 + (index >> 7 & 1) as usize;
                if matches!(ep, RX | TX | NOTIFY) {
                    self.command(ep, CLEAR_STALL, [0; 3]);
                }
                self.acknowledge();
            }
            (0x00 | 0x01, 1 | 3) => self.acknowledge(), // features
            (0x21, 0x43) if len == 0 => self.acknowledge(), // which packets to pass on: all
            _ => self.stall(),
        }
    }

    /// A request without data is fine; the controller asks for its end.
    fn acknowledge(&mut self) {
        if self.three_stage {
            self.stall(); // data to us: no request here has any
        } else {
            self.control = Control::Data;
        }
    }

    fn control_event(&mut self, ep: usize, event: u32, status: u32) {
        match event {
            1 => {
                // a transfer is complete
                self.ep0_busy[ep] = false;
                match self.control {
                    Control::Setup => self.request(),
                    Control::Data => {
                        // the computer's next request came before the end of this
                        if self.word(EP0_TRB + 8) >> 28 == 2 {
                            self.stall();
                        }
                    }
                    Control::Status => self.setup(),
                }
            }
            3 if status & 3 == 2 && self.control == Control::Data => {
                // the computer asks for the end of the request
                self.control = Control::Status;
                let kind = if self.three_stage { STATUS3 } else { STATUS2 };
                self.trb(EP0_TRB, EP0_SETUP, 0, kind | HWO | LST | IOC | ISP);
                self.ep0_busy[ep] = self.start_transfer(ep, EP0_TRB);
            }
            3 if status & 3 == 1 && self.control == Control::Data && ep == EP0_OUT && self.three_stage => {
                // data in the wrong direction
                self.end_transfer(EP0_IN);
                self.stall();
            }
            _ => {}
        }
    }

    fn device_event(&mut self, event: u32) {
        match event {
            0 => {
                self.stop_data();
                self.configured = false;
            }
            1 => {
                // reset by the computer
                self.counts.resets += 1;
                self.stop_data();
                self.configured = false;
                if self.control != Control::Setup {
                    for ep in [EP0_OUT, EP0_IN] {
                        if self.ep0_busy[ep] {
                            self.end_transfer(ep);
                        }
                    }
                    self.stall();
                }
                self.r.write32(DCTL, self.r.read32(DCTL) & !(0xF << 1 | 0xF << 5));
                self.r.write32(DCFG, self.r.read32(DCFG) & !(0x7F << 3));
            }
            2 => {
                self.counts.connects += 1;
                self.configure(EP0_OUT, 0, 64, 0, true);
                self.configure(EP0_IN, 0, 64, 0, true);
            }
            _ => {}
        }
    }

    fn events(&mut self) {
        let count = (self.r.read32(GEVNTCOUNT) & 0xFFFC) as usize;
        for _ in 0..count / 4 {
            let e = self.word(EVENTS + self.event_at);
            self.event_at = (self.event_at + 4) % EVENTS_SIZE;
            self.counts.events += 1;
            if e & 1 != 0 {
                if e >> 1 & 0x7F == 0 {
                    self.device_event(e >> 8 & 0xF);
                }
            } else {
                let ep = (e >> 1 & 0x1F) as usize;
                if ep <= EP0_IN {
                    self.control_event(ep, e >> 6 & 0xF, e >> 12 & 0xF);
                }
                // the other endpoints' rings are looked at instead
            }
            self.r.write32(GEVNTCOUNT, 4);
        }
    }

    // --------------------------------------------------------------- packets

    fn start_data(&mut self) {
        for ep in [RX, TX, NOTIFY] {
            self.command(ep, CLEAR_STALL, [0; 3]);
        }
        // rings of 31 entries and one that leads back to the first
        for ring in [RX_RING, TX_RING] {
            for i in 0..BUFFERS {
                self.set_word(ring + 16 * i + 12, 0);
            }
            self.trb(ring + 16 * (BUFFERS - 1), ring, 0, LINK | HWO);
        }
        for i in 0..BUFFERS - 1 {
            self.give_rx(i);
        }
        (self.rx_at, self.tx_at, self.tx_running) = (0, 0, false);
        self.data_on = self.start_transfer(RX, RX_RING);
        // tell the computer that the cable is in, and how fast it is
        let speed = 480_000_000u32.to_le_bytes();
        let mut note = [0xA1, 0x2A, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        note[8..12].copy_from_slice(&speed);
        note[12..].copy_from_slice(&speed);
        self.put(NOTIFY_DATA, &[0xA1, 0x00, 1, 0, 0, 0, 0, 0]);
        self.put(NOTIFY_DATA + 16, &note);
        self.trb(NOTIFY_TRB + 16, NOTIFY_DATA + 16, 16, NORMAL | HWO | LST | IOC);
        self.trb(NOTIFY_TRB, NOTIFY_DATA, 8, NORMAL | HWO | IOC);
        self.start_transfer(NOTIFY, NOTIFY_TRB);
    }

    fn stop_data(&mut self) {
        if !self.data_on {
            return;
        }
        self.data_on = false;
        self.end_transfer(RX);
        if self.tx_running {
            self.end_transfer(TX);
        }
        self.end_transfer(NOTIFY);
        self.tx_running = false;
    }

    fn give_rx(&mut self, i: usize) {
        self.trb(RX_RING + 16 * i, RX_DATA + BUFFER * i, BUFFER, NORMAL | HWO | CSP | ISP | IOC);
    }

    /// The next frame the computer has sent.
    fn take(&mut self, frame: &mut Vec<u8>) -> bool {
        while self.data_on {
            let at = RX_RING + 16 * self.rx_at;
            if self.word(at + 12) & HWO != 0 {
                return false;
            }
            barrier();
            let len = BUFFER - (self.word(at + 8) as usize & 0xFF_FFFF).min(BUFFER);
            frame.clear();
            for i in (0..len).step_by(4) {
                frame.extend_from_slice(&self.word(RX_DATA + BUFFER * self.rx_at + i).to_le_bytes());
            }
            frame.truncate(len);
            self.give_rx(self.rx_at);
            self.update_transfer(RX);
            self.rx_at = (self.rx_at + 1) % (BUFFERS - 1);
            if len >= 14 {
                self.counts.received += 1;
                return true;
            }
        }
        false
    }

    fn give(&mut self, parts: &[&[u8]]) {
        let mut frame: Vec<u8> = parts.concat();
        if !self.data_on || frame.len() > 1514 {
            self.counts.dropped += 1;
            return;
        }
        if frame.len() < 60 {
            frame.resize(60, 0);
        }
        if frame.len() % 512 == 0 {
            frame.push(0); // the end of a frame is a packet that is not full
        }
        let i = self.tx_at;
        let at = TX_RING + 16 * i;
        // a free entry (the controller takes them as the computer asks)
        if !wait_for(20, || self.word(at + 12) & HWO == 0) {
            self.counts.dropped += 1;
            return;
        }
        self.put(TX_DATA + BUFFER * i, &frame);
        self.trb(at, TX_DATA + BUFFER * i, frame.len(), NORMAL | HWO | IOC);
        self.tx_at = (i + 1) % (BUFFERS - 1);
        if self.tx_running {
            self.update_transfer(TX);
        } else {
            self.tx_running = self.start_transfer(TX, TX_RING);
        }
        self.counts.sent += 1;
    }
}

impl Card for Usb {
    fn describe(&self) -> String {
        let c = &self.counts;
        let state = match (&self.broken, self.started) {
            (Some(why), _) => format!("broken: {why}"),
            (None, false) => String::from("not started"),
            _ if self.data_on => String::from("connected"),
            _ if self.configured => String::from("configured"),
            _ => String::from("waiting for a computer"),
        };
        let mut text = format!("USB ({state})");
        if !self.data_on {
            // how far it has come, for finding out what is wrong
            text += &format!(
                " [{:?} ev {} rst {} con {} set {} stl {} fail {} {:#x} last {:02x?} {:?}",
                self.path, c.events, c.resets, c.connects, c.setups, c.stalls, c.failed, c.last_failed, self.last_setup, self.control
            );
            if self.bank != 0 {
                text += &format!(
                    " dsts {:x} now {} cfg {:x} their {:x?} {:x?} {}",
                    self.r.read32(DSTS),
                    self.trouble(),
                    self.r.read32(GSBUSCFG0),
                    self.theirs,
                    self.their_bank,
                    self.gate
                );
            }
            for t in &self.tried {
                text += &format!(" ; {t}");
            }
            text.push(']');
        } else {
            text += &format!(" {:?} in {} out {} lost {}", self.path, c.received, c.sent, c.dropped);
            for t in &self.tried {
                text += &format!(" ; {t}");
            }
        }
        text
    }

    fn mac(&self) -> [u8; 6] {
        OUR_MAC
    }

    fn send(&mut self, parts: &[&[u8]]) {
        self.give(parts);
    }

    fn receive(&mut self, frame: &mut Vec<u8>) -> bool {
        if !self.started {
            // not before the first look, from when on the computer's
            // questions are answered in time
            self.started = true;
            self.broken = self.start().err();
        }
        if self.broken.is_none() {
            self.events();
        }
        if self.counts.events == 0 && self.deadline != 0 && cpu::time_ms() > self.deadline {
            self.next_path();
        }
        if self.broken.is_some() {
            return false;
        }
        while self.take(frame) {
            if !dhcp::is_request(frame) {
                return true;
            }
            let (ip, peer, mask) = self.ip;
            if let Some(answer) = dhcp::answer(frame, OUR_MAC, ip, peer, mask) {
                self.give(&[&answer]);
            }
        }
        false
    }
}

// ------------------------------------------------------------ descriptors

/// What the device tells about itself: a CDC Ethernet network card.
fn descriptor(kind: u8, index: u8) -> Option<Vec<u8>> {
    Some(match kind {
        // the device (1209:0001 is for private tests)
        1 => [18, 1, 0, 2, 2, 0, 0, 64, 0x09, 0x12, 0x01, 0x00, 0, 1, 1, 2, 3, 1].to_vec(),
        2 => {
            let mut d: Vec<u8> = [9, 2, 0, 0, 2, 1, 0, 0xC0, 50].to_vec();
            d.extend([9, 4, 0, 0, 1, 2, 6, 0, 0]); // interface 0: Ethernet control
            d.extend([5, 0x24, 0, 0x10, 1]); // CDC 1.1
            d.extend([5, 0x24, 6, 0, 1]); // interfaces 0 and 1 belong together
            d.extend([13, 0x24, 15, 4, 0, 0, 0, 0, 0xEA, 0x05, 0, 0, 0]); // string 4: address; 1514
            d.extend([7, 5, 0x82, 3, 16, 0, 9]); // notifications
            d.extend([9, 4, 1, 0, 0, 10, 0, 0, 0]); // interface 1: data, off
            d.extend([9, 4, 1, 1, 2, 10, 0, 0, 0]); // interface 1: data, on
            d.extend([7, 5, 0x81, 2, 0, 2, 0]);
            d.extend([7, 5, 0x01, 2, 0, 2, 0]);
            d[2] = d.len() as u8;
            d
        }
        3 if index == 0 => [4, 3, 9, 4].to_vec(),
        3 => {
            let text = ["tom-os", "tom-os network", "1", THEIR_MAC].get(index as usize - 1)?;
            let mut d: Vec<u8> = [(2 + 2 * text.len()) as u8, 3].to_vec();
            text.bytes().for_each(|b| d.extend([b, 0]));
            d
        }
        6 => [10, 6, 0, 2, 2, 0, 0, 64, 1, 0].to_vec(),
        _ => return None,
    })
}

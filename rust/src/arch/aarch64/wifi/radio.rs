// SPDX-License-Identifier: GPL-2.0-only
// Written with Linux's ath11k driver as the reference, which is under
// BSD-3-Clause-Clear (LICENSES/):
// Copyright (c) 2018-2019 The Linux Foundation. All rights reserved.
// Copyright (c) Qualcomm Technologies, Inc. and/or its subsidiaries.
//! The radio: the rings through which it and the CPU exchange buffers, the
//! messages to its firmware (HTC, carrying WMI commands and events), and
//! Ethernet frames. Follows Linux's ath11k driver for the WCN6750.
//!
//! A ring is an array of entries one side fills and the other empties, with
//! a position each (counted in words). Positions the CPU moves are written
//! to "shadow" registers, which work while the radio sleeps; the radio
//! writes its own to memory.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::super::mmio::Registers;
use super::super::qcom;
use super::wpss::{self, Wpss};
use super::{pause, words};
use crate::cpu;

// commands to the firmware (WMI)
pub const START_SCAN: u32 = 0x3001;
pub const SCAN_CHANNELS: u32 = 0x3003;
pub const VDEV_CREATE: u32 = 0x5001;
pub const VDEV_START: u32 = 0x5003;
pub const VDEV_UP: u32 = 0x5005;
pub const VDEV_PARAM: u32 = 0x5008;
pub const INSTALL_KEY: u32 = 0x5009;
pub const PEER_CREATE: u32 = 0x6001;
pub const PEER_PARAM: u32 = 0x6004;
pub const PEER_ASSOC: u32 = 0x6005;
pub const PEER_QUEUE: u32 = 0x6013;
pub const MGMT_SEND: u32 = 0x7008;
pub const PS_MODE: u32 = 0x9001;
pub const PS_PARAM: u32 = 0x9002;
pub const COUNTRY: u32 = 0x3A001;
// events from it
pub const READY: u32 = 2;
pub const SCAN: u32 = 0x3001;
pub const VDEV_STARTED: u32 = 0x5001;
pub const KEY_INSTALLED: u32 = 0x5003;
pub const KICKED_OUT: u32 = 0x6001;
pub const ASSOC_NOTED: u32 = 0x6006;
pub const ROAM: u32 = 0xB001;
pub const MGMT: u32 = 0x7001;
pub const CHANNELS: u32 = 0x3A003;
pub const CHANNELS_OLD: u32 = 0x3A001;

// parts of the radio
const REO: usize = 0xA3_8000;
const TCL: usize = 0xA4_4000;
const WBM: usize = 0xA3_4000;
const CE: usize = 0x1B8_0000;

// the memory shared with it, from its start
const THEIR_POSITIONS: usize = 0;
const OUR_POSITIONS: usize = 0x400;
const RINGS: usize = 0x1000;
const CE_BUFFERS: usize = 0x10_0000;
const CE_OUT: usize = 0x20_0000;
const MGMT_OUT: usize = 0x2C_0000;
const TX_BUFFERS: usize = 0x30_0000;
const MORE_RINGS: usize = 0x40_0000;
pub const QUEUES: usize = 0x70_0000;
const LINKS: usize = 0xC0_0000;
const RX_BUFFERS: usize = 0xE0_0000;
pub const MEMORY: usize = 0x1E0_0000;

const CE_ENTRIES: usize = 64;
const RX: usize = 4096;
const MONITOR: usize = 256;
const LINK: usize = 16384;
const TX: usize = 256;
const BUFFER: usize = 2048;
/// what comes before a received frame: the radio's description of it, and
/// two bytes that align what follows the Ethernet header
const RX_HEAD: usize = 384 + 2;

/// Where the positions the CPU moves have their shadow registers: the real
/// registers in the order the firmware is told about them.
fn shadows() -> Vec<usize> {
    let mut m = Vec::new();
    m.extend((0..4).map(|i| REO + 0x302C + 8 * i));
    m.extend([REO + 0x305C, REO + 0x3018, REO + 0x3010, REO + 0x3074]);
    m.extend((0..3).map(|i| TCL + 0x2000 + 8 * i));
    m.extend([TCL + 0x2018, TCL + 0x2034, WBM + 0x30B0, WBM + 0x3018]);
    m.extend((0..5).map(|i| WBM + 0x30C4 + 8 * i));
    for c in 0..9 {
        let (from, to) = (CE + 0x2000 * c, CE + 0x1000 + 0x2000 * c);
        match c {
            0 | 3 | 4 | 7 => m.push(from + 0x400),
            1 | 2 | 5 => m.extend([to + 0x400, to + 0x40C]),
            _ => {}
        }
    }
    m
}

#[derive(Clone, Copy)]
struct Ring {
    /// address, entries, words of an entry
    base: usize,
    entries: usize,
    size: usize,
    /// our position, and where the radio writes its own
    at: usize,
    theirs: usize,
    /// where ours is written: a shadow register, or memory
    ours: usize,
}

impl Ring {
    fn words(&self) -> usize {
        self.entries * self.size
    }

    /// Fills the next entry.
    fn put(&mut self, entry: &[u32]) {
        let m = memory(self.base + 4 * self.at);
        entry.iter().enumerate().for_each(|(i, &w)| m.write32(4 * i, w));
        self.at = (self.at + self.size) % self.words();
    }

    /// Tells the radio our position.
    fn ring(&self) {
        qcom::barrier();
        memory(self.ours).write32(0, self.at as u32);
    }

    /// The next entry the radio has filled.
    fn get(&mut self) -> Option<[u32; 16]> {
        if memory(self.theirs).read32(0) as usize == self.at {
            return None;
        }
        qcom::barrier();
        let m = memory(self.base + 4 * self.at);
        let mut entry = [0; 16];
        entry.iter_mut().take(self.size).enumerate().for_each(|(i, w)| *w = m.read32(4 * i));
        self.at = (self.at + self.size) % self.words();
        Some(entry)
    }
}

fn memory(at: usize) -> Registers {
    // SAFETY: the memory shared with the radio, or its registers
    unsafe { Registers::new(at) }
}

pub fn write_bytes(at: usize, data: &[u8]) {
    let m = memory(at);
    for (i, c) in data.chunks(4).enumerate() {
        let mut w = [0; 4];
        w[..c.len()].copy_from_slice(c);
        m.write32(4 * i, u32::from_le_bytes(w));
    }
}

/// `len` bytes from `at` (not necessarily aligned).
fn read_bytes(at: usize, len: usize) -> Vec<u8> {
    let (start, skip) = (at & !3, at & 3);
    let m = memory(start);
    let mut out = Vec::with_capacity(skip + len + 4);
    for i in (0..skip + len).step_by(4) {
        out.extend_from_slice(&m.read32(i).to_le_bytes());
    }
    out.drain(..skip);
    out.truncate(len);
    out
}

pub fn clear(at: usize, len: usize) {
    qcom::flush(at, len);
    let m = memory(at);
    (0..len).step_by(8).for_each(|i| m.write64(i, 0));
    qcom::barrier();
}

/// Part of a message to the firmware: what it is, how long, contents.
pub fn part(tag: u32, body: &[u8]) -> Vec<u8> {
    let mut out = words(&[tag << 16 | body.len() as u32]);
    out.extend_from_slice(body);
    out
}

/// The parts of a message from the firmware.
pub fn parts(mut data: &[u8]) -> Vec<(u32, &[u8])> {
    let mut out = Vec::new();
    while let Some((head, rest)) = data.split_at_checked(4) {
        let head = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let Some((body, rest)) = rest.split_at_checked(head as usize & 0xFFFF) else { break };
        out.push((head >> 16, body));
        data = rest;
    }
    out
}

pub fn word(data: &[u8], n: usize) -> u32 {
    data.get(4 * n..4 * n + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub struct Radio {
    registers: usize,
    pub memory: usize,
    shadows: Vec<usize>,
    /// queues for messages to the firmware (by number), and from it
    ce_out: [Option<Ring>; 8],
    /// (empty buffers, filled ones, our place among the buffers)
    ce_in: [Option<(Ring, Ring, usize)>; 8],
    out: usize,
    // frames
    tx: Ring,
    tx_done: Ring,
    tx_busy: [bool; TX],
    tx_next: usize,
    released: Ring,
    returns: Ring,
    received: [Ring; 4],
    exceptions: Ring,
    errors: Ring,
    refill: Ring,
    mac_ring: Ring,
    monitor: Ring,
    // messages
    sequence: [u8; 8],
    credits: u32,
    wmi: u32,
    htt: u32,
    commands: VecDeque<Vec<u8>>,
    pub events: VecDeque<(u32, Vec<u8>)>,
    control: VecDeque<Vec<u8>>,
    mgmt_out: usize,
    pub frames: VecDeque<Vec<u8>>,
    pub counts: (u32, u32, u32),
}

impl Radio {
    fn address(&self, offset: usize) -> usize {
        address(self.registers, offset)
    }

    /// A shadow register by the real one.
    fn shadow(&self, real: usize) -> usize {
        let i = self.shadows.iter().position(|&s| s == real).unwrap_or(0);
        self.registers + 0x504 + 4 * i
    }

    /// Tells the firmware how the CPU will talk to the radio and starts it,
    /// then sets everything up. `memory` is `MEMORY` bytes it can reach.
    pub fn start(wpss: &mut Wpss, registers: usize, memory_at: usize) -> Result<Radio, String> {
        qcom::let_through(0x1400, 1)?;
        clear(memory_at, QUEUES + 0x1_0000);
        clear(memory_at + LINKS, LINK * 128);
        // the queues as the firmware sees them: number, direction, entries, size, flags
        let queues: [[u32; 5]; 9] = [
            [0, 2, 32, 2048, 0],
            [1, 1, 32, 2048, 0],
            [2, 1, 32, 2048, 0],
            [3, 2, 32, 2048, 0],
            [4, 2, 256, 256, 8],
            [5, 1, 32, 2048, 0],
            [6, 3, 32, 16384, 0],
            [7, 4, 0, 0, 8],
            [8, 3, 32, 16384, 0],
        ];
        // which service uses which: service, direction, queue
        let mut services: Vec<[u32; 3]> = Vec::new();
        for s in [0x104, 0x102, 0x101, 0x103, 0x100] {
            services.extend([[s, 2, 3], [s, 1, 2]]);
        }
        services.extend([[1, 2, 0], [1, 1, 2], [0x300, 2, 4], [0x300, 1, 1]]);
        let shadows = shadows();
        let list = |count: usize, data: Vec<u8>| [&[count as u8][..], &data].concat();
        let shadow_words: Vec<u32> = shadows.iter().map(|&s| s as u32).collect();
        wpss.request(0x23, &[
            (0x10, b"WIN"),
            (0x11, &list(queues.len(), words(queues.as_flattened()))),
            (0x12, &list(services.len(), words(services.as_flattened()))),
            (0x14, &list(shadows.len(), words(&shadow_words))),
        ])?;
        wpss.request(0x22, &[(1, &0u32.to_le_bytes()), (0x10, &[0])])?;
        let end = cpu::time_ms() + 200;
        while cpu::time_ms() < end {
            pause();
        }

        let nothing = Ring { base: 0, entries: 1, size: 1, at: 0, theirs: 0, ours: 0 };
        let mut r = Radio {
            registers,
            memory: memory_at,
            shadows,
            ce_out: [None; 8],
            ce_in: [None; 8],
            out: 0,
            tx: nothing,
            tx_done: nothing,
            tx_busy: [false; TX],
            tx_next: 0,
            released: nothing,
            returns: nothing,
            received: [nothing; 4],
            exceptions: nothing,
            errors: nothing,
            refill: nothing,
            mac_ring: nothing,
            monitor: nothing,
            sequence: [0; 8],
            credits: 1,
            wmi: 0,
            htt: 0,
            commands: VecDeque::new(),
            events: VecDeque::new(),
            control: VecDeque::new(),
            mgmt_out: 0,
            frames: VecDeque::new(),
            counts: (0, 0, 0),
        };
        r.message_rings();
        r.frame_rings();
        r.post();

        // the firmware's greeting; then the two services
        r.control_answer()?;
        r.htt = r.connect(0x300, 8)?;
        r.wmi = r.connect(0x100, 1 << 8)?;
        r.htc(0, 0, &words(&[5, 0, 0]), 0);
        // it tells what it can do
        r.wait(3000, "its abilities", |e| (e.0 == 0x4022).then_some(()))?;
        let mut config = [0u32; 72];
        let values = [
            (0, 3), (1, 16), (2, 3), (3, 3), (4, 2), (5, 32), (6, 16), (7, 3), (8, 3), (9, 100), (10, 100), (11, 100),
            (12, 40), (13, 2), (14, 4), (15, 3), (16, 3), (17, 8), (21, 1024), (27, 2), (28, 1024), (29, 10), (30, 1),
            (31, 8), (32, 2), (33, 32), (34, 22), (43, 32), (53, 1), (67, 512), (68, 16),
        ];
        values.into_iter().for_each(|(i, v)| config[i] = v);
        let init = [part(0x4A, &[0; 28]), part(0x4B, &words(&config)), part(0x12, &[])].concat();
        r.command(1, &init);
        r.wait(4000, "the radio", |e| (e.0 == READY).then_some(()))?;
        r.register_rings();
        let end = cpu::time_ms() + 500;
        while cpu::time_ms() < end {
            r.poll();
            pause();
        }
        match wpss::crash() {
            Some(why) => Err(why),
            None => Ok(r),
        }
    }

    // -------------------------------------------------------------- rings

    /// A ring the CPU fills: registers of its set-up (`r0`) and of its
    /// positions (`r2`), its number, memory, entries, words of an entry,
    /// and when it would interrupt.
    #[allow(clippy::too_many_arguments)]
    fn to_radio(&self, r0: usize, r2: usize, id: usize, base: usize, entries: usize, size: usize, timer: u32, low: u32) -> Ring {
        let ring = Ring { base, entries, size, at: 0, theirs: self.memory + THEIR_POSITIONS + 4 * id, ours: self.shadow(r2) };
        self.setup_to_radio(r0, r2, &ring, timer, low);
        ring
    }

    fn setup_to_radio(&self, r0: usize, r2: usize, ring: &Ring, timer: u32, low: u32) {
        let (c, p) = (memory(self.address(r0)), memory(self.address(r2)));
        c.write32(0, ring.base as u32);
        c.write32(4, (ring.words() as u32) << 8);
        c.write32(8, ring.size as u32);
        c.write32(0x30, timer << 16 | if low == 0 { ring.size as u32 } else { 0 });
        c.write32(0x34, low * ring.size as u32);
        if r0 != WBM + 0x874 {
            c.write32(0x1C, ring.theirs as u32);
            c.write32(0x20, 0);
        }
        p.write32(0, 0);
        p.write32(4, 0);
        memory(ring.theirs).write32(0, 0);
        c.write32(0x10, 1 << 1 | 1 << 6);
    }

    /// A ring the radio fills.
    fn from_radio(&self, r0: usize, r2: usize, id: usize, base: usize, entries: usize, size: usize) -> Ring {
        let ring = Ring { base, entries, size, at: 0, theirs: self.memory + THEIR_POSITIONS + 4 * id, ours: self.shadow(r2 + 4) };
        let (c, p) = (memory(self.address(r0)), memory(self.address(r2)));
        c.write32(0, base as u32);
        c.write32(4, (ring.words() as u32) << 8);
        c.write32(8, (id << 8 | size) as u32);
        c.write32(0x24, (0x1000 >> 3) << 16 | size as u32);
        c.write32(0x14, ring.theirs as u32);
        c.write32(0x18, 0);
        p.write32(0, 0);
        p.write32(4, 0);
        memory(ring.theirs).write32(0, 0);
        c.write32(0x10, 1 << 6);
        ring
    }

    /// The rings for messages ("copy engines").
    fn message_rings(&mut self) {
        let mut at = self.memory + RINGS;
        let mut take = |n: usize| {
            at += n;
            at - n
        };
        for c in [0, 3, 4, 7] {
            let base = CE + 0x2000 * c;
            self.ce_out[c] = Some(self.to_radio(base, base + 0x400, 32 + c, take(0x400), 32, 4, 0, 0));
        }
        for c in [1, 2, 5] {
            let base = CE + 0x1000 + 0x2000 * c;
            let empty = self.to_radio(base, base + 0x400, 56 + c, take(0x400), CE_ENTRIES, 2, 1024, CE_ENTRIES as u32 - 3);
            let control = memory(self.address(base + 0xB0));
            control.write32(0, control.read32(0) & !0xFFFF | BUFFER as u32);
            let full = self.from_radio(base + 0x58, base + 0x408, 80 + c, take(0x800), CE_ENTRIES, 4);
            self.ce_in[c] = Some((empty, full, 0));
        }
    }

    fn ce_buffer(&self, c: usize, i: usize) -> usize {
        let n = match c {
            1 => 0,
            2 => 1,
            _ => 2,
        };
        self.memory + CE_BUFFERS + (n * CE_ENTRIES + i) * BUFFER
    }

    /// Gives the radio buffers for its messages.
    fn post(&mut self) {
        for c in [1, 2, 5] {
            let Some((mut empty, full, at)) = self.ce_in[c] else { continue };
            for i in 0..CE_ENTRIES - 1 {
                empty.put(&[self.ce_buffer(c, i) as u32, 0]);
            }
            empty.ring();
            self.ce_in[c] = Some((empty, full, at));
        }
    }

    /// The rings for frames and what the radio needs to handle them.
    fn frame_rings(&mut self) {
        let mut at = self.memory + MORE_RINGS;
        let mut take = |words: usize| {
            let start = at.next_multiple_of(256);
            at = start + 4 * words;
            start
        };
        // descriptions of what it is working on, in a ring of its own
        let theirs = self.memory + THEIR_POSITIONS + 4 * 104;
        let mut idle =
            Ring { base: take(LINK * 2), entries: LINK, size: 2, at: 0, theirs, ours: self.shadow(WBM + 0x30B0) };
        let (c, p) = (memory(self.address(WBM + 0x874)), memory(self.address(WBM + 0x30B0)));
        c.write32(0, idle.base as u32);
        c.write32(4, (idle.words() as u32) << 8);
        c.write32(8, 2);
        c.write32(0x30, 256 << 16 | 2);
        c.write32(0x34, 0);
        p.write32(0, 0);
        p.write32(4, 0);
        for i in 0..LINK - 1 {
            idle.put(&[(self.memory + LINKS + 128 * i) as u32, 1 << 8]);
        }
        c.write32(0x10, 1 << 1 | 1 << 6);
        idle.ring();
        let to = |r: &Radio, r0, r2, id, base, entries, size| r.to_radio(r0, r2, id, base, entries, size, 256, 0);
        self.returns = to(self, WBM + 0x1EC, WBM + 0x3018, 105, take(64 * 8), 64, 8);
        to(self, TCL + 0x79C, TCL + 0x2018, 24, take(32 * 8), 32, 8);
        self.from_radio(TCL + 0x8A4, TCL + 0x2030, 25, take(32 * 9), 32, 9);
        self.tx = to(self, TCL + 0x694, TCL + 0x2000, 16, take(512 * 8), 512, 8);
        for i in 0..512 {
            memory(self.tx.base + 32 * i).write32(0, 0x144 << 1 | 28 << 10);
        }
        self.tx_done = self.from_radio(WBM + 0x924, WBM + 0x30C0, 106, take(512 * 8), 512, 8);
        to(self, REO + 0x13C, REO + 0x3018, 6, take(32 * 8), 32, 8);
        self.released = self.from_radio(WBM + 0x924 + 3 * 0x58, WBM + 0x30D8, 109, take(512 * 8), 512, 8);
        self.exceptions = self.from_radio(REO + 0x3FC, REO + 0x3058, 5, take(128 * 16), 128, 16);
        let orders = to(self, REO + 0xE4, REO + 0x3010, 8, take(64 * 10), 64, 10);
        for i in 0..64 {
            memory(orders.base + 40 * i).write32(4, i as u32 + 1);
        }
        self.from_radio(REO + 0x504, REO + 0x3070, 9, take(128 * 26), 128, 26);
        for i in 0..4 {
            self.received[i] = self.from_radio(REO + 0x1EC + 0x58 * i, REO + 0x3028 + 8 * i, i, take(512 * 16), 512, 16);
        }
        // let frames that wait for an earlier one go after a while
        let enable = memory(self.address(REO));
        enable.write32(0, enable.read32(0) | 3 << 2);

        // rings whose positions are both in memory (to the radio: ours)
        let (ours, theirs) = (self.memory + OUR_POSITIONS, self.memory + THEIR_POSITIONS);
        let mut local = |id: usize, entries: usize, size: usize| Ring {
            base: take(entries * size),
            entries,
            size,
            at: 0,
            theirs: theirs + 4 * id,
            ours: ours + 4 * (id - 128),
        };
        self.refill = local(128, RX, 2);
        self.mac_ring = local(129, 1024, 2);
        self.errors = local(133, 256, 8);
        self.monitor = local(132, MONITOR, 2);
    }

    /// Gives the radio buffers for frames and tells the firmware of the
    /// rings it serves itself.
    fn register_rings(&mut self) {
        qcom::flush(self.memory + RX_BUFFERS, (RX + MONITOR) * BUFFER);
        for i in 0..RX - 1 {
            self.refill.put(&[(self.memory + RX_BUFFERS + BUFFER * i) as u32, 4 << 8 | (i as u32 + 1) << 11]);
        }
        self.refill.ring();
        for i in 0..MONITOR {
            self.monitor.put(&[(self.memory + RX_BUFFERS + BUFFER * (RX + i)) as u32, 4 << 8 | (i as u32 + 1) << 11]);
        }
        self.monitor.at = 2 * (MONITOR - 1);
        self.monitor.ring();
        let htt = |r: &mut Radio, m: &[u32]| {
            let eid = r.htt;
            r.htc(eid, 4, &words(m), 0);
        };
        htt(self, &[0]); // version
        // ring, its kind for the firmware, 2: between CPU and firmware, 1: to
        // the radio, 0: from it, radio number, when it is low
        let rings = [(self.refill, 5, 2, 0, 512), (self.mac_ring, 0, 1, 1, 128), (self.errors, 7, 0, 1, 0), (self.monitor, 1, 1, 1, 32)];
        for (ring, kind, way, radio, low) in rings {
            let (head, tail) = if way == 0 { (ring.theirs, ring.ours) } else { (ring.ours, ring.theirs) };
            let size = ring.size as u32;
            let info = ring.words() as u32 | size << 16 | if way == 1 { 1 << 25 } else { 0 };
            let interrupt = if low == 0 { size } else { 0 } | (500 >> 3) << 16;
            htt(self, &[
                0xB | radio << 8 | kind << 16 | way << 24,
                ring.base as u32, 0, info, head as u32, 0, tail as u32, 0, 0, 0, 0, interrupt, low,
            ]);
        }
        // which frames to pass on: data for us and for everybody
        htt(self, &[0xC | 1 << 8, BUFFER as u32, 0, 0, 1 << 24, 1 << 18 | 1 << 21 | 1 << 24, 0xFF]);
        htt(self, &[0xC | 1 << 8 | 1 << 16, 0, 0, 0, 0, 0, 0x1F00]);
    }

    // ----------------------------------------------------------- messages

    /// Sends a message to the firmware: endpoint, queue, contents, flags.
    fn htc(&mut self, endpoint: u32, queue: usize, data: &[u8], flags: u32) {
        let n = endpoint as usize & 7;
        let mut m = words(&[endpoint | flags << 8 | (data.len() as u32) << 16, (self.sequence[n] as u32) << 8]);
        self.sequence[n] = self.sequence[n].wrapping_add(1);
        m.extend_from_slice(data);
        let at = self.memory + CE_OUT + 0x1000 * (self.out % 64);
        self.out += 1;
        write_bytes(at, &m);
        if let Some(ring) = &mut self.ce_out[queue] {
            ring.put(&[at as u32, (m.len() as u32) << 16, 0, 0]);
            ring.ring();
        }
    }

    fn control_answer(&mut self) -> Result<Vec<u8>, String> {
        let end = cpu::time_ms() + 5000;
        while cpu::time_ms() < end {
            self.poll();
            if let Some(m) = self.control.pop_front() {
                return Ok(m);
            }
            pause();
        }
        Err(wpss::crash().unwrap_or_else(|| String::from("the radio does not answer")))
    }

    fn connect(&mut self, service: u32, flags: u32) -> Result<u32, String> {
        self.htc(0, 0, &words(&[2 | service << 16, flags]), 0);
        let m = self.control_answer()?;
        let status = word(&m, 1);
        if status & 0xFF == 0 { Ok(status >> 8 & 0xFF) } else { Err(format!("service {service:#x} refused")) }
    }

    /// A command to the firmware (sent when it has room for one).
    pub fn command(&mut self, id: u32, parts: &[u8]) {
        let mut m = words(&[id]);
        m.extend_from_slice(parts);
        self.commands.push_back(m);
        self.send_commands();
    }

    fn send_commands(&mut self) {
        while self.credits > 0 {
            let Some(m) = self.commands.pop_front() else { return };
            self.credits -= 1;
            let eid = self.wmi;
            self.htc(eid, 3, &m, 1);
        }
    }

    /// Takes what has come in.
    pub fn poll(&mut self) {
        for c in [1, 2, 5] {
            let Some((mut empty, mut full, mut at)) = self.ce_in[c] else { continue };
            let mut any = false;
            while let Some(entry) = full.get() {
                let len = (entry[0] >> 16) as usize;
                if len >= 8 && len <= BUFFER {
                    let m = read_bytes(self.ce_buffer(c, at), len);
                    self.message(&m);
                }
                // the free place among the buffers goes back
                let free = (at + CE_ENTRIES - 1) % CE_ENTRIES;
                empty.put(&[self.ce_buffer(c, free) as u32, 0]);
                at = (at + 1) % CE_ENTRIES;
                any = true;
            }
            if any {
                full.ring();
                empty.ring();
            }
            self.ce_in[c] = Some((empty, full, at));
        }
        self.send_commands();
        if self.wmi != 0 {
            self.poll_frames();
        }
    }

    fn message(&mut self, m: &[u8]) {
        let (head, control) = (word(m, 0), word(m, 1));
        let (endpoint, flags, len) = (head & 0xFF, head >> 8 & 0xFF, (head >> 16) as usize);
        let Some(mut body) = m.get(8..8 + len) else { return };
        if flags & 2 != 0 {
            // how many commands it has room for, at the end
            let at = body.len().saturating_sub(control as usize & 0xFF);
            let (data, mut tail) = body.split_at(at);
            body = data;
            while let [kind, len, _, _, rest @ ..] = tail {
                let Some(record) = rest.get(..*len as usize) else { break };
                if *kind == 1 {
                    let ours = record.chunks_exact(4).filter(|r| r[0] as u32 == self.wmi);
                    self.credits += ours.map(|r| r[1] as u32).sum::<u32>();
                }
                tail = &rest[*len as usize..];
            }
        }
        if body.is_empty() {
            return;
        }
        if endpoint == 0 {
            self.control.push_back(body.to_vec());
        } else if endpoint == self.wmi && body.len() >= 4 {
            // (its debugging messages are not for us)
            let id = word(body, 0) & 0xFF_FFFF;
            if id != 0x1D011 && id != 0x1D003 {
                if self.events.len() >= 256 {
                    self.events.pop_front();
                }
                self.events.push_back((id, body[4..].to_vec()));
            }
        }
    }

    /// Waits for an event `wanted` makes something of.
    pub fn wait<T>(&mut self, ms: u64, what: &str, mut wanted: impl FnMut(&(u32, Vec<u8>)) -> Option<T>) -> Result<T, String> {
        let end = cpu::time_ms() + ms;
        loop {
            self.poll();
            while let Some(e) = self.events.pop_front() {
                if let Some(result) = wanted(&e) {
                    return Ok(result);
                }
            }
            if cpu::time_ms() > end {
                return Err(wpss::crash().unwrap_or_else(|| format!("waited in vain for {what}")));
            }
            if crate::console::break_pending() {
                return Err(String::from("interrupted"));
            }
            pause();
        }
    }

    /// Sends a management frame.
    pub fn manage(&mut self, frame: &[u8]) {
        let at = self.memory + MGMT_OUT + 0x800 * (self.mgmt_out % 32);
        self.mgmt_out += 1;
        write_bytes(at, frame);
        let start = &frame[..frame.len().min(64)];
        let head = words(&[0, self.mgmt_out as u32, 0, at as u32, 0, frame.len() as u32, start.len() as u32, 0]);
        let mut padded = start.to_vec();
        padded.resize(start.len().next_multiple_of(4), 0);
        self.command(MGMT_SEND, &[part(0x1A6, &head), part(0x11, &padded)].concat());
    }

    // ------------------------------------------------------------- frames

    /// Sends an Ethernet frame.
    pub fn send(&mut self, frame: &[u8]) {
        self.frames_sent();
        let Some(i) = (0..TX).map(|n| (self.tx_next + n) % TX).find(|&i| !self.tx_busy[i]) else {
            self.counts.2 += 1;
            return;
        };
        if frame.len() > 1514 {
            return;
        }
        self.tx_next = (i + 1) % TX;
        self.tx_busy[i] = true;
        let at = self.memory + TX_BUFFERS + BUFFER * i;
        let mut padded = frame.to_vec();
        padded.resize(frame.len().max(60), 0);
        write_bytes(at, &padded);
        // an Ethernet frame, of virtual device 0
        let what = 2 << 2 | 2 << 14 | 0x401 << 16;
        self.tx.put(&[
            0x144 << 1 | 28 << 10, at as u32, 3 << 8 | (i as u32) << 11, what, padded.len() as u32, 1 << 21, 0, 0,
        ]);
        self.tx.ring();
        self.counts.1 += 1;
    }

    /// Buffers of frames that are gone can be used again.
    fn frames_sent(&mut self) {
        let mut any = false;
        while let Some(e) = self.tx_done.get() {
            any = true;
            // (5: a note about a broadcast, whose own entry comes, too)
            if e[2] & 7 != 3 || e[2] >> 9 & 0xF != 5 {
                self.tx_busy[(e[1] >> 11) as usize % TX] = false;
            }
        }
        if any {
            self.tx_done.ring();
        }
    }

    fn poll_frames(&mut self) {
        self.frames_sent();
        // The radio writes reports there that nobody reads, but when there
        // is no room for them it stops receiving: all but one of the
        // entries are always free again.
        let m = &mut self.monitor;
        let free = (memory(m.theirs).read32(0) as usize + m.words() - m.size) % m.words();
        if free != m.at {
            m.at = free;
            m.ring();
        }
        let mut refilled = false;
        for n in 0..5 {
            let mut ring = if n < 4 { self.received[n] } else { self.exceptions };
            let mut any = false;
            while let Some(e) = ring.get() {
                any = true;
                let number = (e[1] >> 11) as usize & 0x3_FFFF;
                let len = (e[4] >> 3) as usize & 0x3FFF;
                if e[7] & 1 << 8 != 0 {
                    refilled |= self.give_back(e[0], e[1]);
                    continue;
                }
                if !(1..RX).contains(&number) {
                    continue;
                }
                let at = self.memory + RX_BUFFERS + BUFFER * (number - 1);
                if (14..=1600).contains(&len) && self.frames.len() < 256 {
                    self.frames.push_back(read_bytes(at + RX_HEAD, len));
                    self.counts.0 += 1;
                }
                self.refill.put(&[at as u32, 4 << 8 | (number as u32) << 11]);
                refilled = true;
            }
            if any {
                ring.ring();
            }
            if n < 4 {
                self.received[n] = ring;
            } else {
                self.exceptions = ring;
            }
        }
        // what the radio could not make sense of: only the memory is of use
        let mut any = false;
        while let Some(e) = self.released.get() {
            any = true;
            if e[2] >> 6 & 7 == 0 {
                refilled |= self.refill_with(e[0], e[1]);
            }
        }
        if any {
            self.released.ring();
        }
        any = false;
        while let Some(e) = self.errors.get() {
            any = true;
            refilled |= self.give_back(e[0], e[1]);
        }
        if any {
            self.errors.ring();
        }
        if refilled {
            self.refill.ring();
        }
    }

    /// Gives a buffer back to the radio, if it is one of those for frames.
    fn refill_with(&mut self, at: u32, info: u32) -> bool {
        let number = (info >> 11) as usize & 0x3_FFFF;
        let ours = (1..RX).contains(&number) && at as usize == self.memory + RX_BUFFERS + BUFFER * (number - 1);
        if ours && info >> 8 & 7 == 4 {
            self.refill.put(&[at, 4 << 8 | (number as u32) << 11]);
        }
        ours && info >> 8 & 7 == 4
    }

    /// Gives back a description of several buffers, and them.
    fn give_back(&mut self, at: u32, info: u32) -> bool {
        let links = self.memory + LINKS;
        if !(links..links + 128 * LINK).contains(&(at as usize)) || at % 128 != 0 {
            return false;
        }
        let m = memory(at as usize);
        let mut any = false;
        for i in 0..6 {
            let (buffer, about, flags) = (m.read32(32 + 16 * i), m.read32(36 + 16 * i), m.read32(40 + 16 * i));
            if buffer == 0 {
                break;
            }
            any |= self.refill_with(buffer, about);
            if flags & 2 != 0 {
                break; // the last one
            }
        }
        // (from the CPU; a description, to the idle ones)
        self.returns.put(&[at, info, 4 | 1 << 6, 0, 0, 0, 0, 0]);
        self.returns.ring();
        any
    }
}

/// Where the register at `offset` is: the radio shows three windows of its
/// registers.
fn address(registers: usize, offset: usize) -> usize {
    registers
        + match offset {
            _ if offset < 0x8_0000 => offset,
            _ if (offset ^ 0xA0_0000) < 0x7_FFFF => 0x8_0000 + (offset & 0x7_FFFF),
            _ => 0x10_0000 + (offset & 0x7_FFFF),
        }
}

/// A channel for the firmware: frequency, whether it must not send there
/// unasked.
pub fn channel(frequency: u32, listen_only: bool) -> Vec<u8> {
    let mode = if frequency < 3000 { 1 } else { 0 }; // 802.11g, 802.11a
    let info = mode | (listen_only as u32) << 7;
    part(0x50, &words(&[frequency, frequency, 0, info, 20 << 8 | 20 << 16, 20 << 8]))
}

/// Keeps `data` a multiple of four bytes long.
pub fn even(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0; data.len().next_multiple_of(4)];
    out[..data.len()].copy_from_slice(data);
    out
}

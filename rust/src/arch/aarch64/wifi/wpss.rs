// SPDX-License-Identifier: GPL-2.0-only
// Written with Linux's ath11k driver as the reference, which is under
// BSD-3-Clause-Clear (LICENSES/):
// Copyright (c) 2018-2019 The Linux Foundation. All rights reserved.
// Copyright (c) Qualcomm Technologies, Inc. and/or its subsidiaries.
//! The processor that runs the radio's firmware (Qualcomm's "WPSS"): loads
//! it, has the phone's firmware check and start it, and talks to it.
//!
//! The way to it has several layers: memory shared by the chip's processors
//! (SMEM); in it, words with one writer each for signals (SMP2P) and two
//! queues for messages (GLINK); over those, packets between numbered ports
//! (QRTR), and requests to the radio firmware's service (QMI). Follows
//! Linux's drivers of those names.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::debug::firmware as secure_call;
use super::super::mmio::Registers;
use super::super::qcom::{self, wait_for};
use super::{firmware, pause, words};
use crate::cpu;

/// the processor's memory, and its number at the phone's firmware
const MEMORY: usize = 0x9BB0_0000;
const MEMORY_SIZE: usize = 0x190_0000;
const PAS: u64 = 6;
/// its number among the chip's processors, and for interrupts between them
const HOST: u32 = 13;
const CLIENT: u32 = 24;

const SHARED: usize = 0x81D0_0000;
const SHARED_SIZE: usize = 0x20_0000;
const LOCK: usize = 0x1F4_3000;
const INTERRUPTS: usize = 0x40_5000;
const POWER_MAILBOX: usize = 0xC30_0000;

/// the radio firmware's service
const WLAN_SERVICE: u32 = 69;
const CONTROL: u32 = 0xFFFF_FFFE;
const PORT: u32 = 0x4001;

pub(crate) fn memory(at: usize) -> Registers {
    // SAFETY: memory or registers of the chip's that this driver shares
    unsafe { Registers::new(at) }
}

/// Interrupts another processor.
pub(crate) fn kick(client: u32, signal: u32) {
    memory(INTERRUPTS).write32(0xC, client << 16 | signal);
}

pub(crate) fn write_bytes(at: usize, data: &[u8]) {
    let m = memory(at);
    for (i, c) in data.chunks(4).enumerate() {
        let mut w = [0; 4];
        w[..c.len()].copy_from_slice(c);
        m.write32(4 * i, u32::from_le_bytes(w));
    }
}

pub(crate) fn read_bytes(at: usize, len: usize) -> Vec<u8> {
    let m = memory(at);
    let mut out = Vec::with_capacity(len + 4);
    for i in (0..len).step_by(4) {
        out.extend_from_slice(&m.read32(i).to_le_bytes());
    }
    out.truncate(len);
    out
}

fn barrier() {
    qcom::barrier();
}

// ---------------------------------------------------------- shared memory

/// Where the part of the shared memory for us and `host` is (None: the part
/// for everybody), and its line size.
fn partition(host: Option<u32>) -> Option<(usize, usize)> {
    let table = memory(SHARED + SHARED_SIZE - 4096);
    if table.read32(0) != u32::from_le_bytes(*b"$TOC") {
        return None;
    }
    (0..table.read32(8).min(64) as usize).find_map(|i| {
        let e = table.at(32 + 48 * i);
        let hosts = e.read32(12);
        let wanted = match host {
            Some(h) => hosts == h << 16 || hosts == h,
            None => hosts == 0xFFFE_FFFE,
        };
        (wanted && e.read32(0) as usize + e.read32(4) as usize <= SHARED_SIZE)
            .then(|| (SHARED + e.read32(0) as usize, e.read32(16) as usize))
    })
}

/// An item's address and length.
pub(crate) fn item(host: Option<u32>, number: u32) -> Option<(usize, usize)> {
    let (base, line) = partition(host)?;
    let p = memory(base);
    let (size, end, cached) = (p.read32(8) as usize, p.read32(12) as usize, p.read32(16) as usize);
    let entry = |at: usize| {
        let e = p.at(at);
        let (head, len, padding) = (e.read32(0), e.read32(4) as usize, e.read32(8));
        (head & 0xFFFF == 0xA5A5 && len <= size).then_some((head >> 16, len, padding as usize & 0xFFFF, padding as usize >> 16))
    };
    let mut at = 32;
    while at + 16 <= end.min(size) {
        let (n, len, pad, before) = entry(at)?;
        if n == number {
            return Some((base + at + 16 + before, len - pad.min(len)));
        }
        at += 16 + before + len;
    }
    // the others, from the end down
    let head = 16usize.next_multiple_of(line.max(1));
    let mut at = size.checked_sub(head)?;
    while line != 0 && at >= cached {
        let (n, len, pad, _) = entry(at)?;
        if n == number {
            return Some((base + at.checked_sub(len)?, len - pad.min(len)));
        }
        at = at.checked_sub(len + head)?;
    }
    None
}

/// Makes an item in the part shared with WPSS, if there is none.
fn make_item(number: u32, size: usize) -> Option<usize> {
    if let Some((at, _)) = item(Some(HOST), number) {
        return Some(at);
    }
    let (base, _) = partition(Some(HOST))?;
    let lock = memory(LOCK);
    let locked = wait_for(500, || {
        lock.write32(0, 1);
        lock.read32(0) == 1
    });
    let p = memory(base);
    let (end, cached, len) = (p.read32(12) as usize, p.read32(16) as usize, size.next_multiple_of(8));
    let room = locked && end + 16 + len <= cached;
    if room {
        let e = p.at(end);
        e.write32(0, 0xA5A5 | number << 16);
        e.write32(4, len as u32);
        e.write32(8, (len - size) as u32);
        e.write32(12, 0);
        (0..len).step_by(4).for_each(|i| e.write32(16 + i, 0));
        barrier();
        p.write32(12, (end + 16 + len) as u32);
    }
    if locked {
        lock.write32(0, 0);
    }
    room.then_some(base + end + 16)
}

/// Why the firmware gave up, if it has.
pub fn crash() -> Option<String> {
    let (at, _) = item(Some(HOST), 617)?;
    let signals = memory(at);
    let count = (signals.read32(12) >> 16).min(16) as usize;
    let gave_up = (0..count).any(|i| {
        let e = signals.at(20 + 20 * i);
        e.read32(0) == u32::from_le_bytes(*b"slav") && e.read32(16) & 1 != 0
    });
    if !gave_up {
        return None;
    }
    let text = item(None, 626).map(|(at, len)| read_bytes(at, len.min(120))).unwrap_or_default();
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    Some(format!("the radio's firmware stopped ({})", String::from_utf8_lossy(&text[..end])))
}

// ------------------------------------------------------------- its start

/// Tells the power processor something.
pub(crate) fn tell_power(text: &str) -> bool {
    const UP: u32 = 0xFFFF;
    let m = memory(POWER_MAILBOX);
    if m.read32(0) != 0x4D41_494C || m.read32(4) != 1 {
        return false;
    }
    let kick = || kick(0, 0);
    if m.read32(0x2C) != UP || m.read32(0x30) != UP {
        m.write32(0x10, m.read32(0xC));
        m.write32(0x24, UP);
        kick();
        if !wait_for(1000, || m.read32(0x28) == UP) {
            return false;
        }
        m.write32(0x2C, UP);
        kick();
        if !wait_for(1000, || m.read32(0x14) == UP) {
            return false;
        }
        m.write32(0x18, UP);
        kick();
        if !wait_for(1000, || m.read32(0x30) == UP) {
            return false;
        }
    }
    let at = m.read32(0x38) as usize;
    let mut message = [0; 64];
    message[..text.len()].copy_from_slice(text.as_bytes());
    write_bytes(POWER_MAILBOX + at + 4, &message);
    m.write32(at, 64);
    barrier();
    kick();
    wait_for(1000, || m.read32(at) == 0)
}

fn secure(command: u64, info: u64, args: [u64; 3]) -> Result<(), String> {
    let [a, b, c] = args;
    let r = secure_call([0x4200_0000 | 2 << 8 | command, info, a, b, c, 0, 0, 0]);
    if r[0] == 0 && r[1] == 0 { Ok(()) } else { Err(format!("firmware call {command}: {:#x} {:#x}", r[0], r[1])) }
}

/// Stops the firmware.
pub fn stop() {
    let _ = secure(6, 1, [PAS, 0, 0]);
}

/// Loads and starts the firmware.
fn load(scratch: usize) -> Result<(), String> {
    if let Some((desc, _)) = item(Some(HOST), 478).filter(|_| item(Some(HOST), 616).is_some()) {
        // it has been running: stop it, and forget what was said
        // (refused if it has crashed and is down already)
        let _ = secure(6, 1, [PAS, 0, 0]);
        qcom::wait_ms(300);
        (0..8).for_each(|i| memory(desc).write32(4 * i, 0));
        if let Some((ours, _)) = item(Some(HOST), 616) {
            (0..4).for_each(|i| memory(ours).write32(20 + 20 * i + 16, 0));
        }
    }
    if !tell_power("{class: image, res: load_state, name: wpss, val: on}") {
        return Err(String::from("the power processor does not answer"));
    }
    // its supplies and the bus its check uses, as much as they can do
    for (name, value) in [("cx.lvl", 9), ("mx.lvl", 11), ("xo.lvl", 3), ("CE0", 0x7FFF_FFFF)] {
        let register = qcom::supply(name.as_bytes()).ok_or_else(|| format!("no {name}"))?;
        if !qcom::power_request(register, value) {
            return Err(format!("{name} refused"));
        }
    }
    let file = |name: &str| firmware::file(name).ok_or_else(|| format!("no {name}"));
    let head = file("wpss.mdt")?;
    let word = |at: usize| -> Option<usize> {
        Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let bad = || String::from("wpss.mdt is damaged");
    // what is to be checked
    qcom::flush(scratch, 0x4000);
    (0..0x4000).step_by(4).for_each(|i| memory(scratch).write32(i, 0));
    if head.len() > 0x4000 {
        return Err(bad());
    }
    write_bytes(scratch, head);
    barrier();
    secure(1, 0x82, [PAS, scratch as u64, 0])?;
    secure(2, 3, [PAS, MEMORY as u64, MEMORY_SIZE as u64])?;
    // its pieces, each to its place
    qcom::flush(MEMORY, MEMORY_SIZE);
    let table = word(28).ok_or_else(bad)?;
    for i in 0..word(44).ok_or_else(bad)? & 0xFFFF {
        let field = |n: usize| word(table + 32 * i + 4 * n).ok_or_else(bad);
        let (kind, to, len, room) = (field(0)?, field(3)?, field(4)?, field(5)?);
        if kind != 1 || room == 0 {
            continue;
        }
        let place = to.checked_sub(MEMORY).filter(|o| o + room <= MEMORY_SIZE).ok_or_else(bad)?;
        let data = if len != 0 { file(&format!("wpss.b{i:02}"))? } else { &[] };
        let to = MEMORY + place;
        write_bytes(to, data);
        let m = memory(to);
        (data.len().next_multiple_of(4)..room).step_by(4).for_each(|o| m.write32(o, 0));
        pause();
    }
    barrier();
    secure(5, 1, [PAS, 0, 0])
}

// --------------------------------------------------------------- messages

pub struct Wpss {
    /// where the queues' positions are, our queue to it, its queue to us
    positions: Registers,
    to: usize,
    from: usize,
    /// buffers it has announced (size, number), and those in use
    buffers: Vec<(u32, u32)>,
    lent: Vec<(u32, u32)>,
    opened: bool,
    /// a message being received in pieces
    part: Vec<u8>,
    inbox: VecDeque<Vec<u8>>,
    extra: u32,
    /// the radio service's node and port
    service: Option<(u32, u32)>,
    number: u16,
    answers: Vec<(u16, Vec<u8>)>,
    /// unasked messages of the service: number, contents
    pub news: Vec<(u16, Vec<u8>)>,
}

const QUEUE: u32 = 16384;

impl Wpss {
    pub fn start(scratch: usize) -> Result<Wpss, String> {
        load(scratch)?;
        let quiet = || String::from("the radio's processor does not answer");
        let mut ready = None;
        let end = cpu::time_ms() + 5000;
        while ready.is_none() && cpu::time_ms() < end {
            pause();
            ready = (|| {
                let find = |n| item(Some(HOST), n).map(|i| i.0);
                let (positions, to, from) = (find(478)?, find(479)?, find(480)?);
                find(617)?;
                (memory(positions).read32(12) != 0).then_some((positions, to, from))
            })();
        }
        let (positions, to, from) = ready.ok_or_else(quiet)?;
        Self::signals().ok_or_else(quiet)?;
        let positions = memory(positions);
        positions.write32(8, 0);
        positions.write32(4, 0);
        let mut w = Wpss {
            positions,
            to,
            from,
            buffers: Vec::new(),
            lent: Vec::new(),
            opened: false,
            part: Vec::new(),
            inbox: VecDeque::new(),
            extra: 100,
            service: None,
            number: 0,
            answers: Vec::new(),
            news: Vec::new(),
        };
        w.command(0, 1, 1, &[]); // version 1
        let end = cpu::time_ms() + 8000;
        while w.service.is_none() {
            if cpu::time_ms() > end {
                return Err(crash().unwrap_or_else(|| String::from("no radio service")));
            }
            w.poll();
            pause();
        }
        Ok(w)
    }

    /// Sets up the signal words; answers its start signal.
    fn signals() -> Option<()> {
        let ours = make_item(616, 340)?;
        let (theirs, _) = item(Some(HOST), 617)?;
        let (o, t) = (memory(ours), memory(theirs));
        if o.read32(0) != 0x504D_5324 {
            o.write32(0, 0x504D_5324);
            o.write32(8, HOST << 16);
            o.write32(12, 16);
            o.write32(4, 0x100);
            barrier();
            o.write32(4, 0x101);
            kick(CLIENT, 2);
            qcom::wait_ms(200);
            o.write32(4, 1 | t.read32(4) & 0x100);
            for (i, name) in ["master-kernel", "wlan", "wlan_soc_wake", "wlan_ep_power_save"].into_iter().enumerate() {
                let mut entry = [0u8; 20];
                entry[..name.len().min(16)].copy_from_slice(&name.as_bytes()[..name.len().min(16)]);
                write_bytes(ours + 20 + 20 * i, &entry);
            }
            barrier();
            o.write32(12, 16 | 4 << 16);
            kick(CLIENT, 2);
        }
        qcom::wait_ms(300);
        // the acknowledgement follows its restart flag
        let flags = o.read32(16) & !2 | (t.read32(16) & 1) << 1;
        if flags != o.read32(16) {
            o.write32(16, flags);
            kick(CLIENT, 2);
        }
        qcom::wait_ms(200);
        Some(())
    }

    /// Writes into our queue.
    fn write(&mut self, data: &[u8]) {
        let len = data.len().next_multiple_of(8) as u32;
        let p = self.positions;
        // room for it
        wait_for(200, || (p.read32(0).wrapping_sub(p.read32(4)).wrapping_sub(1) & (QUEUE - 1)) > len + 16);
        let head = p.read32(4) & (QUEUE - 8);
        let mut at = head;
        for c in data.chunks(4) {
            let mut w = [0; 4];
            w[..c.len()].copy_from_slice(c);
            memory(self.to).write32(at as usize, u32::from_le_bytes(w));
            at = (at + 4) % QUEUE;
        }
        barrier();
        p.write32(4, (head + len) % QUEUE);
        barrier();
        kick(CLIENT, 0);
    }

    fn command(&mut self, command: u16, a: u16, b: u32, data: &[u8]) {
        let mut m = words(&[command as u32 | (a as u32) << 16, b]);
        m.extend_from_slice(data);
        self.write(&m);
    }

    /// Announces a buffer for messages to us.
    fn announce(&mut self, size: u32, number: u32) {
        self.command(5, 1, 1, &words(&[size, number]));
    }

    fn receive(&mut self) {
        loop {
            let p = self.positions;
            let (tail, head) = (p.read32(8) & (QUEUE - 8), p.read32(12) & (QUEUE - 8));
            let waiting = head.wrapping_sub(tail) & (QUEUE - 1);
            if waiting < 8 {
                return;
            }
            barrier();
            let queue = memory(self.from);
            let word = |at: u32| queue.read32(((tail + at) % QUEUE) as usize);
            let (first, b) = (word(0), word(4));
            let (command, a) = (first & 0xFFFF, (first >> 16) as u16);
            let bytes = |at: u32, len: u32| -> Vec<u8> {
                let mut out = Vec::new();
                (0..len).step_by(4).for_each(|i| out.extend_from_slice(&word(at + i).to_le_bytes()));
                out.truncate(len as usize);
                out
            };
            let mut len = 8;
            // (contents are copied before the queue moves on)
            let mut reply: Option<(u16, u16, u32)> = None;
            let mut open = false;
            let mut wanted = None;
            match command {
                0 => reply = Some((1, 1, b & 1)),
                2 => {
                    len = 8 + b;
                    let name = bytes(8, b.min(64));
                    open = name.starts_with(b"IPCRTR\0") && !self.opened;
                    reply = Some((4, a, 0));
                }
                5 => {
                    len = 8 + 8 * b;
                    for i in 0..b.min(64) {
                        self.buffers.push((word(8 + 8 * i), word(12 + 8 * i)));
                    }
                }
                6 | 14 => {
                    if let Some(i) = self.lent.iter().position(|l| l.1 == b) {
                        let buffer = self.lent.swap_remove(i);
                        if command == 14 {
                            self.buffers.push(buffer);
                        }
                    }
                }
                7 => {
                    reply = Some((8, a, 1));
                    wanted = Some(b);
                }
                9 | 12 => {
                    let (size, left) = (word(8), word(12));
                    len = 16 + size;
                    if size <= QUEUE && self.part.len() < 65536 {
                        self.part.extend(bytes(16, size));
                    }
                    if left == 0 {
                        self.inbox.push_back(core::mem::take(&mut self.part));
                        reply = Some((14, 1, b));
                    }
                }
                _ => {}
            }
            p.write32(8, (tail + len.next_multiple_of(8)) % QUEUE);
            barrier();
            kick(CLIENT, 0);
            if let Some((command, a, b)) = reply {
                self.command(command, a, b, &[]);
            }
            if open {
                self.opened = true;
                self.command(2, 1, 7, b"IPCRTR\0");
                let sizes = [(0x800, 5), (0x2000, 3), (0x4400, 2)];
                let mut number = 1;
                for (size, count) in sizes {
                    for _ in 0..count {
                        self.announce(size, number);
                        number += 1;
                    }
                }
            }
            if let Some(size) = wanted {
                self.extra += 1;
                self.announce(size, self.extra);
            }
        }
    }

    /// Sends a packet to a node and port.
    fn packet(&mut self, kind: u32, from: u32, to: (u32, u32), data: &[u8]) {
        let mut m = words(&[1, kind, 1, from, 0, data.len() as u32, to.0, to.1]);
        m.extend_from_slice(data);
        m.resize(m.len().next_multiple_of(4), 0);
        let len = m.len() as u32;
        let fits = |w: &Wpss| {
            let sizes = w.buffers.iter().enumerate().filter(|(_, b)| b.0 >= len);
            sizes.min_by_key(|(_, b)| b.0).map(|(i, _)| i)
        };
        if fits(self).is_none() {
            self.command(7, 1, len, &[]); // ask for one
            let end = cpu::time_ms() + 1000;
            while fits(self).is_none() && cpu::time_ms() < end {
                self.receive();
            }
        }
        let Some(i) = fits(self) else { return };
        let buffer = self.buffers.remove(i);
        self.lent.push(buffer);
        let mut head = words(&[len, 0]);
        head.extend_from_slice(&m);
        self.command(9, 1, buffer.1, &head);
    }

    pub fn poll(&mut self) {
        self.receive();
        while let Some(m) = self.inbox.pop_front() {
            let word = |at: usize| m.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let half = |at: usize| word(at & !3) >> (8 * (at & 2)) & 0xFFFF;
            let port = |p: u32| if p == 0xFFFE { CONTROL } else { p };
            // two kinds of header
            let (kind, from, to, confirm, data) = match m.first() {
                Some(1) if m.len() >= 32 => (word(4), (word(8), word(12)), word(28), word(16) != 0, &m[32..]),
                Some(3) if m.len() >= 16 => {
                    let skip = 16 + m[3] as usize;
                    (m[1] as u32, (half(8), port(half(10))), port(half(14)), m[2] & 1 != 0, m.get(skip..).unwrap_or(&[]))
                }
                _ => continue,
            };
            let field = |n: usize| data.get(4 * n..4 * n + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            match kind {
                2 => self.packet(2, CONTROL, (from.0, CONTROL), &words(&[2, 0, 0, 0, 0])),
                4 if field(1) == WLAN_SERVICE => self.service = Some((field(3), field(4))),
                1 if data.len() >= 7 => {
                    let half = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
                    match data[0] {
                        2 => self.answers.push((half(1), data[7..].to_vec())),
                        4 => self.news.push((half(3), data[7..].to_vec())),
                        _ => {}
                    }
                }
                _ => {}
            }
            if confirm {
                let data = words(&[7, 1, to, 0, 0]);
                self.packet(7, to, from, &data);
            }
        }
    }

    /// A request to the radio's service; returns the answer's fields.
    pub fn request(&mut self, id: u16, fields: &[(u8, &[u8])]) -> Result<Vec<(u8, Vec<u8>)>, String> {
        let mut body = Vec::new();
        for (kind, value) in fields {
            body.push(*kind);
            body.extend_from_slice(&(value.len() as u16).to_le_bytes());
            body.extend_from_slice(value);
        }
        self.number = self.number % 0xFFF0 + 1;
        let number = self.number;
        let mut m = Vec::new();
        m.push(0);
        for v in [number, id, body.len() as u16] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        m.extend_from_slice(&body);
        let service = self.service.ok_or("no radio service")?;
        self.packet(1, PORT, service, &m);
        let end = cpu::time_ms() + 8000;
        let answer = loop {
            self.poll();
            if let Some(i) = self.answers.iter().position(|a| a.0 == number) {
                break self.answers.swap_remove(i).1;
            }
            if cpu::time_ms() > end {
                return Err(crash().unwrap_or_else(|| format!("request {id:#x}: no answer")));
            }
            pause();
        };
        let mut out = Vec::new();
        let mut rest = answer.as_slice();
        while let [kind, l, h, tail @ ..] = rest {
            let len = u16::from_le_bytes([*l, *h]) as usize;
            let Some(value) = tail.get(..len) else { break };
            out.push((*kind, value.to_vec()));
            rest = &tail[len..];
        }
        match out.iter().find(|f| f.0 == 2).map(|f| f.1.as_slice()) {
            Some([0, 0, ..]) => Ok(out),
            result => Err(format!("request {id:#x} refused ({result:02x?})")),
        }
    }

    /// Brings the radio firmware up; returns where the radio's registers are.
    pub fn prepare(&mut self, host: (usize, usize)) -> Result<usize, String> {
        let yes = [1u8];
        self.request(0x20, &[(0x10, &yes), (0x15, &0x4B4E_454Cu32.to_le_bytes()), (0x18, &yes), (0x1B, &yes)])?;
        let mut ranges = Vec::new();
        for v in [host.0 as u64, host.1 as u64, 0xA640_0000, 0xC0_0000, 0, 0] {
            ranges.extend_from_slice(&v.to_le_bytes());
        }
        let one = 1u32.to_le_bytes();
        self.request(0x34, &[(0x10, &one), (0x14, &yes), (0x1A, &[0]), (0x1F, &ranges), (0x20, &one)])?;
        self.request(0x24, &[])?;
        for name in ["smpb1", "smpb2", "smpb3"] {
            let register = qcom::supply(name.as_bytes()).ok_or_else(|| format!("no {name}"))?;
            qcom::power_request(register + 4, 1); // on (its voltage stays as it is)
        }
        qcom::wait_ms(50);
        let info = self.request(0x4C, &[])?;
        let address = info.iter().find(|f| f.0 == 0x10).and_then(|f| f.1.get(..8)?.try_into().ok());
        let address = u64::from_le_bytes(address.ok_or("no register address")?) as usize;
        for (name, kind) in [("regdb.bin", 4u8), ("bdwlan.elf", 1)] {
            let data = firmware::file(name).ok_or_else(|| format!("no {name}"))?;
            let pieces = data.chunks(6144);
            let last = pieces.len() - 1;
            for (i, piece) in pieces.enumerate() {
                let mut body = (piece.len() as u16).to_le_bytes().to_vec();
                body.extend_from_slice(piece);
                self.request(0x25, &[
                    (1, &yes),
                    (0x10, &0xFFu32.to_le_bytes()),
                    (0x11, &(data.len() as u32).to_le_bytes()),
                    (0x12, &(i as u32).to_le_bytes()),
                    (0x13, &body),
                    (0x14, &[(i == last) as u8]),
                    (0x15, &[kind]),
                ])?;
            }
        }
        // until it says it is ready
        let end = cpu::time_ms() + 10_000;
        while !self.news.iter().any(|n| n.0 == 0x38) {
            if cpu::time_ms() > end {
                return Err(crash().unwrap_or_else(|| String::from("the radio's firmware does not get ready")));
            }
            self.poll();
            pause();
        }
        Ok(address)
    }
}

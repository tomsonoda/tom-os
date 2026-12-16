// SPDX-License-Identifier: GPL-2.0-only
//! The phone's audio processor (Qualcomm's "ADSP"): loads its firmware, has
//! the phone's firmware check and start it, and talks to it.
//!
//! Messages go through two queues in the memory the chip's processors share
//! (GLINK), in named channels. The processor asks, over one of them (QRTR),
//! where its own parts are, which Linux answers with a table ("pd-mapper"),
//! and its audio part is started with a request over another (FastRPC).
//! Follows Linux's qcom_q6v5_pas.c, qcom_glink_native.c, qrtr, qcom_pd_mapper.c
//! and fastrpc.c.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::debug::firmware as secure_call;
use super::super::qcom::{self, wait_for};
use super::super::wifi::firmware;
use super::super::wifi::wpss::{item, kick, memory, read_bytes, tell_power, write_bytes};
use super::{note, pause, words};
use crate::cpu;

/// the processor's memory, and its number at the phone's firmware; the same
/// for the description of the board that it wants first
const MEMORY: (usize, usize) = (0x9930_0000, 0x280_0000);
const PAS: u64 = 1;
const BOARD_MEMORY: (usize, usize) = (0x9928_0000, 0x8_0000);
const BOARD_PAS: u64 = 0x24;
/// its number among the chip's processors, and for interrupts between them
const HOST: u32 = 2;
const CLIENT: u32 = 3;
/// memory its audio part takes for itself (in the modem's region, which is
/// idle here), and whose it becomes
const HEAP: (u64, u64) = (0x8AC0_0000, 0xC0_0000);
const HEAP_OWNERS: [u32; 2] = [0x16, 0x25];
/// the number its requests for memory go by
const REQUESTS: u64 = 3;

const CONTROL: u32 = 0xFFFF_FFFE;
/// our port for its questions about where its parts are
const PARTS_PORT: u32 = 0x4001;

fn secure(what: &str, service: u64, command: u64, info: u64, args: [u64; 4]) -> Result<(), String> {
    let [a, b, c, d] = args;
    let r = secure_call([0x4200_0000 | service << 8 | command, info, a, b, c, d, 0, 0]);
    if r[0] == 0 && r[1] == 0 { Ok(()) } else { Err(format!("{what}: {:#x} {:#x}", r[0], r[1])) }
}

fn zero(at: usize, len: usize) {
    let m = memory(at);
    (0..len).step_by(4).for_each(|i| m.write32(i, 0));
}

/// Loads one firmware (`name`.mdt and its pieces) to its place.
fn load(name: &str, pas: u64, place: (usize, usize), scratch: usize) -> Result<(), String> {
    let file = |name: &str| firmware::file(name).ok_or_else(|| format!("no {name}"));
    let head = file(&format!("{name}.mdt"))?;
    let bad = || format!("{name}.mdt is damaged");
    let word = |at: usize| -> Result<usize, String> {
        head.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(bad)
    };
    if head.len() > 0x4000 {
        return Err(bad());
    }
    qcom::flush(scratch, 0x4000);
    zero(scratch, 0x4000);
    write_bytes(scratch, head);
    qcom::barrier();
    secure("firmware check", 2, 1, 0x82, [pas, scratch as u64, 0, 0])?;
    secure("firmware memory", 2, 2, 3, [pas, place.0 as u64, place.1 as u64, 0])?;
    qcom::flush(place.0, place.1);
    // its pieces: it can be put anywhere, the lowest goes to the start
    let (table, count) = (word(28)?, word(44)? & 0xFFFF);
    let piece = |i: usize| -> Result<Option<(usize, usize, usize)>, String> {
        let field = |n: usize| word(table + 32 * i + 4 * n);
        let (kind, to, len, room, flags) = (field(0)?, field(3)?, field(4)?, field(5)?, field(6)?);
        Ok((kind == 1 && flags >> 24 & 7 != 2 && room != 0).then_some((to, len, room)))
    };
    let mut lowest = usize::MAX;
    for i in 0..count {
        if let Some((to, _, _)) = piece(i)? {
            lowest = lowest.min(to);
        }
    }
    for i in 0..count {
        let Some((to, len, room)) = piece(i)? else { continue };
        let at = to - lowest;
        if at + room > place.1 {
            return Err(bad());
        }
        let data = if len != 0 { file(&format!("{name}.b{i:02}"))? } else { &[] };
        if data.len() != len || len > room {
            return Err(format!("{name}.b{i:02} is damaged"));
        }
        write_bytes(place.0 + at, data);
        let m = memory(place.0 + at);
        (data.len().next_multiple_of(4)..room).step_by(4).for_each(|o| m.write32(o, 0));
        pause();
    }
    qcom::barrier();
    Ok(())
}

/// Gives the audio part's memory to it (Linux's qcom_scm_assign_mem).
fn give_heap(page: usize) -> Result<(), String> {
    qcom::flush(page, 4096);
    zero(page, 4096);
    let mut what = Vec::new();
    [HEAP.0, HEAP.1].iter().for_each(|v| what.extend_from_slice(&v.to_le_bytes()));
    let mut to = Vec::new();
    for owner in HEAP_OWNERS {
        to.extend_from_slice(&words(&[owner, 7, 0, 0, 0, 0])); // may read, write, run
    }
    let (at_what, at_from, at_to, at_rest) = (page, page + 64, page + 128, page + 256);
    write_bytes(at_what, &what);
    write_bytes(at_from, &words(&[3])); // from us
    write_bytes(at_to, &to);
    let mut rest = Vec::new();
    [4, at_to as u64, to.len() as u64, 0].iter().for_each(|v| rest.extend_from_slice(&v.to_le_bytes()));
    write_bytes(at_rest, &rest);
    qcom::flush(page, 4096);
    let info = 7 | 1 << 4 | 1 << 8 | 1 << 12;
    secure("memory for the audio part", 0xC, 0x16, info, [at_what as u64, what.len() as u64, at_from as u64, at_rest as u64])
}

/// Why the processor gave up, if it says so.
pub fn crash() -> Option<String> {
    let (at, len) = item(None, 423)?;
    let text = read_bytes(at, len.min(120));
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    (end != 0).then(|| String::from_utf8_lossy(&text[..end]).into_owned())
}

// --------------------------------------------------------------- channels

pub struct Channel {
    name: &'static str,
    ours: u32,
    theirs: Option<u32>,
    confirmed: bool,
    /// buffers it has announced for messages to it (size, number), and
    /// those in use
    buffers: Vec<(u32, u32)>,
    lent: Vec<(u32, u32)>,
    /// a buffer it asked for before the channel was open
    wanted: Option<u32>,
    next_buffer: u32,
    part: Vec<u8>,
    pub inbox: VecDeque<Vec<u8>>,
}

struct Early {
    name: Vec<u8>,
    theirs: u32,
    /// a buffer it asked for, and those it announced
    wanted: Option<u32>,
    buffers: Vec<(u32, u32)>,
}

pub struct Adsp {
    /// where the queues' positions are, our queue to it, its queue to us
    positions: usize,
    to: (usize, u32),
    from: (usize, u32),
    up: bool,
    channels: Vec<Channel>,
    /// channels it opened that we have not (yet)
    early: Vec<Early>,
    /// its node on the packet network, once it has said hello
    node: Option<u32>,
    /// may wait (in the thread that starts it; not later, when the
    /// scheduler's tick polls it)
    patient: bool,
}

/// The channels: requests to the audio service, to start its audio part,
/// and the packet network.
pub const AUDIO: usize = 0;
const START: usize = 1;
const PACKETS: usize = 2;
/// and the battery's manager (its "pmic_glink": Linux's pmic_glink.c and
/// qcom_battmgr.c), which is in the processor too
pub const BATTERY: usize = 3;

impl Adsp {
    /// Starts the processor and its audio part. `scratch`: 0x6000 bytes.
    pub fn start(scratch: usize) -> Result<Adsp, String> {
        for stream in [0x1001, 0x1061, 0x1003, 0x1063] {
            qcom::let_through(stream, 0)?;
        }
        // its supplies, as much as they can do, and the bus its check uses
        for (name, value) in [("lcx.lvl", 6), ("lmx.lvl", 6), ("cx.lvl", 9), ("mx.lvl", 11), ("xo.lvl", 3), ("CE0", 0x7FFF_FFFF)] {
            let register = qcom::supply(name.as_bytes()).ok_or_else(|| format!("no {name}"))?;
            if !qcom::power_request(register, value) {
                return Err(format!("{name} refused"));
            }
        }
        if !tell_power("{class: image, res: load_state, name: adsp, val: on}") {
            return Err(String::from("the power processor does not answer"));
        }
        if let Some((positions, _)) = item(Some(HOST), 478) {
            // it has been running: stop it, and forget what was said
            let _ = secure("stop", 2, 6, 1, [PAS, 0, 0, 0]);
            qcom::wait_ms(300);
            zero(positions, 32);
        } else if let Err(why) = give_heap(scratch + 0x4000) {
            note(&why); // (it stays given until the phone restarts)
        }
        load("adsp_dtb", BOARD_PAS, BOARD_MEMORY, scratch)?;
        load("adsp", PAS, MEMORY, scratch)?;
        secure("start of the board's description", 2, 5, 1, [BOARD_PAS, 0, 0, 0])?;
        secure("start", 2, 5, 1, [PAS, 0, 0, 0])?;
        note("processor started");
        let quiet = || crash().unwrap_or_else(|| String::from("the audio processor does not answer"));
        let mut queues = None;
        let end = cpu::time_ms() + 10_000;
        while queues.is_none() && cpu::time_ms() < end {
            pause();
            queues = (|| Some((item(Some(HOST), 478)?.0, item(Some(HOST), 479)?, item(Some(HOST), 480)?)))();
        }
        let (positions, to, from) = queues.ok_or_else(quiet)?;
        let mut a = Adsp { positions, to: (to.0, to.1 as u32), from: (from.0, from.1 as u32), up: false, channels: Vec::new(), early: Vec::new(), node: None, patient: true };
        a.command(0, 1, 1, &[]); // version 1
        a.wait(3000, |a| a.up).ok_or_else(quiet)?;
        a.wait(1000, |_| false);
        a.open("adsp_apps", &[(0x200, 20)])?;
        a.open("fastrpcglink-apps-dsp", &[(0x200, 20)])?;
        a.open("IPCRTR", &[(0x800, 5), (0x2000, 3), (0x4400, 2)])?;
        a.wait(1500, |a| a.node.is_some()).ok_or_else(quiet)?;
        // we are where it can ask for its parts
        let node = a.node.unwrap_or(5);
        a.packet(4, CONTROL, (node, CONTROL), &words(&[4, 64, 0x101, 1, PARTS_PORT]));
        a.wait(2000, |_| false);
        a.start_audio_part(scratch + 0x5000)?;
        note("audio part started");
        a.wait(3000, |_| false);
        // (without it there is still sound)
        if let Err(why) = a.open("PMIC_RTR_ADSP_APPS", &[(0x400, 4)]) {
            note(&why);
        }
        Ok(a)
    }

    /// Polls until `done` holds, `ms` at most.
    fn wait(&mut self, ms: u64, done: impl Fn(&Adsp) -> bool) -> Option<()> {
        let end = cpu::time_ms() + ms;
        loop {
            self.poll();
            if done(self) {
                return Some(());
            }
            if cpu::time_ms() > end {
                return None;
            }
            pause();
        }
    }

    // ------------------------------------------------------------- queues

    fn write(&mut self, data: &[u8]) {
        let len = data.len().next_multiple_of(8) as u32;
        let (p, size) = (memory(self.positions), self.to.1);
        if size == 0 || len + 8 >= size {
            return;
        }
        wait_for(200, || (p.read32(0).wrapping_sub(p.read32(4)).wrapping_sub(1) % size) >= len + 8);
        let head = p.read32(4) % size & !7;
        let mut at = head;
        for i in (0..len as usize).step_by(4) {
            let mut w = [0; 4];
            let c = &data[i.min(data.len())..(i + 4).min(data.len())];
            w[..c.len()].copy_from_slice(c);
            memory(self.to.0).write32(at as usize, u32::from_le_bytes(w));
            at = (at + 4) % size;
        }
        qcom::barrier();
        p.write32(4, (head + len) % size);
        qcom::barrier();
        kick(CLIENT, 0);
    }

    fn command(&mut self, command: u16, a: u16, b: u32, data: &[u8]) {
        let mut m = words(&[command as u32 | (a as u32) << 16, b]);
        m.extend_from_slice(data);
        self.write(&m);
    }

    fn open(&mut self, name: &'static str, buffers: &[(u32, u32)]) -> Result<(), String> {
        let ours = self.channels.len() as u32 + 1;
        let i = self.channels.len();
        // (it may have opened its side before we came)
        let early = self.early.iter().position(|e| e.name == name.as_bytes()).map(|k| self.early.swap_remove(k));
        let (theirs, wanted, known) = early.map_or((None, None, Vec::new()), |e| (Some(e.theirs), e.wanted, e.buffers));
        self.channels.push(Channel {
            name,
            ours,
            theirs,
            confirmed: false,
            buffers: known,
            lent: Vec::new(),
            wanted,
            next_buffer: 1,
            part: Vec::new(),
            inbox: VecDeque::new(),
        });
        let mut text = name.as_bytes().to_vec();
        text.push(0);
        self.command(2, ours as u16, text.len() as u32, &text);
        self.wait(3000, |a| a.channels[i].confirmed && a.channels[i].theirs.is_some())
            .ok_or_else(|| crash().unwrap_or_else(|| format!("the audio processor does not open {name}")))?;
        let wanted = self.channels[i].wanted.take().map(|size| (size, 1));
        for (size, count) in buffers.iter().copied().chain(wanted) {
            for _ in 0..count {
                self.announce(i, size);
            }
        }
        Ok(())
    }

    /// Announces a buffer for messages to us.
    fn announce(&mut self, channel: usize, size: u32) {
        let c = &mut self.channels[channel];
        let (ours, number) = (c.ours, c.next_buffer);
        c.next_buffer += 1;
        self.command(5, ours as u16, 1, &words(&[size, number]));
    }

    fn receive(&mut self) {
        loop {
            let (p, size) = (memory(self.positions), self.from.1);
            if size == 0 {
                return;
            }
            let (tail, head) = (p.read32(8) % size & !7, p.read32(12) % size & !7);
            let waiting = head.wrapping_add(size).wrapping_sub(tail) % size;
            if waiting < 8 {
                return;
            }
            qcom::barrier();
            let queue = memory(self.from.0);
            let mut d = Vec::with_capacity(waiting as usize);
            (0..waiting).step_by(4).for_each(|i| d.extend_from_slice(&queue.read32(((tail + i) % size) as usize).to_le_bytes()));
            let word = |at: usize| d.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let mut at = 0;
            let mut replies: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
            while d.len() - at >= 8 {
                let (first, b) = (word(at), word(at + 4));
                let (command, a) = (first & 0xFFFF, first >> 16);
                let len = match command {
                    2 => 8 + b as usize,
                    5 => 8 + 8 * b as usize,
                    9 | 12 if d.len() - at >= 16 => 16 + word(at + 8) as usize,
                    9 | 12 => usize::MAX,
                    _ => 8,
                };
                if len > d.len() - at {
                    break; // not all there yet
                }
                let theirs = |s: &Adsp| s.channels.iter().position(|c| c.theirs == Some(a));
                match command {
                    0 => {
                        replies.push((1, 1, b & 1, Vec::new()));
                        self.up = true;
                    }
                    1 => self.up = true,
                    2 => {
                        let name: Vec<u8> = d[at + 8..at + 8 + (b as usize).min(64)].iter().copied().take_while(|&c| c != 0).collect();
                        match self.channels.iter_mut().find(|c| c.name.as_bytes() == name.as_slice()) {
                            Some(c) => c.theirs = Some(a),
                            None => self.early.push(Early { name, theirs: a, wanted: None, buffers: Vec::new() }),
                        }
                        replies.push((4, a as u16, 0, Vec::new()));
                    }
                    4 => {
                        if let Some(c) = self.channels.iter_mut().find(|c| c.ours == a) {
                            c.confirmed = true;
                        }
                    }
                    3 => replies.push((11, a as u16, 0, Vec::new())),
                    5 => {
                        let known = theirs(self);
                        let buffers = match known {
                            Some(i) => Some(&mut self.channels[i].buffers),
                            None => self.early.iter_mut().find(|e| e.theirs == a).map(|e| &mut e.buffers),
                        };
                        if let Some(buffers) = buffers {
                            (0..(b as usize).min(64)).for_each(|j| buffers.push((word(at + 8 + 8 * j), word(at + 12 + 8 * j))));
                        }
                    }
                    6 | 14 => {
                        if let Some(i) = theirs(self) {
                            let c = &mut self.channels[i];
                            if let Some(k) = c.lent.iter().position(|l| l.1 == b) {
                                let buffer = c.lent.swap_remove(k);
                                if command == 14 {
                                    c.buffers.push(buffer);
                                }
                            }
                        }
                    }
                    7 => match theirs(self) {
                        Some(i) => {
                            let c = &mut self.channels[i];
                            let (ours, number) = (c.ours as u16, c.next_buffer);
                            c.next_buffer += 1;
                            replies.push((5, ours, 1, words(&[b, number])));
                            replies.push((8, ours, 1, Vec::new()));
                        }
                        // answered once we open it
                        None => self.early.iter_mut().filter(|e| e.theirs == a).for_each(|e| e.wanted = Some(b)),
                    },
                    9 | 12 => {
                        let (size, left) = (word(at + 8) as usize, word(at + 12));
                        if let Some(i) = theirs(self) {
                            let c = &mut self.channels[i];
                            if c.part.len() + size <= 1 << 16 {
                                c.part.extend_from_slice(&d[at + 16..at + 16 + size]);
                            }
                            if left == 0 {
                                let whole = core::mem::take(&mut c.part);
                                c.inbox.push_back(whole);
                                replies.push((14, c.ours as u16, b, Vec::new()));
                            }
                        }
                    }
                    _ => {}
                }
                at += len.next_multiple_of(8);
            }
            if at == 0 {
                return;
            }
            p.write32(8, (tail + at as u32) % size);
            qcom::barrier();
            kick(CLIENT, 0);
            for (command, a, b, data) in replies {
                self.command(command, a, b, &data);
            }
        }
    }

    /// Sends a message on a channel; false if the other side has no buffer
    /// for it (`wait`: asks for one, and waits).
    pub fn send(&mut self, channel: usize, data: &[u8], wait: bool) -> bool {
        let len = data.len() as u32;
        let fits = |a: &Adsp| {
            let sizes = a.channels[channel].buffers.iter().enumerate().filter(|(_, b)| b.0 >= len);
            sizes.min_by_key(|(_, b)| b.0).map(|(i, _)| i)
        };
        if fits(self).is_none() && wait && self.patient {
            let ours = self.channels[channel].ours as u16;
            self.command(7, ours, len, &[]);
            let end = cpu::time_ms() + 2000;
            while fits(self).is_none() && cpu::time_ms() < end {
                self.receive();
                pause();
            }
        }
        let Some(i) = fits(self) else { return false };
        let c = &mut self.channels[channel];
        let buffer = c.buffers.remove(i);
        c.lent.push(buffer);
        let ours = c.ours as u16;
        let mut m = words(&[len, 0]);
        m.extend_from_slice(data);
        self.command(9, ours, buffer.1, &m);
        true
    }

    /// Sends `data` on a channel if it is open and the processor has room
    /// for it now; otherwise asks for room (for a later try) and gives
    /// false. Never waits.
    pub fn offer(&mut self, channel: usize, data: &[u8]) -> bool {
        let Some(c) = self.channels.get(channel).filter(|c| c.confirmed && c.theirs.is_some()) else { return false };
        let len = data.len() as u32;
        if !c.buffers.iter().any(|b| b.0 >= len) {
            let ours = c.ours as u16;
            self.command(7, ours, len, &[]);
            return false;
        }
        self.send(channel, data, false)
    }

    /// Whether a channel is open.
    pub fn open_channel(&self, channel: usize) -> bool {
        self.channels.get(channel).is_some_and(|c| c.confirmed && c.theirs.is_some())
    }

    /// From now on nothing waits.
    pub fn hurry(&mut self) {
        self.patient = false;
    }

    pub fn inbox(&mut self, channel: usize) -> &mut VecDeque<Vec<u8>> {
        &mut self.channels[channel].inbox
    }

    // ----------------------------------------------------- packet network

    /// Sends a packet to a node and port.
    fn packet(&mut self, kind: u32, from: u32, to: (u32, u32), data: &[u8]) {
        let mut m = words(&[1, kind, 1, from, 0, data.len() as u32, to.0, to.1]);
        m.extend_from_slice(data);
        m.resize(m.len().next_multiple_of(4), 0);
        self.send(PACKETS, &m, true);
    }

    /// Takes what has come, and answers what the processor asks.
    pub fn poll(&mut self) {
        self.receive();
        while let Some(m) = self.channels.get_mut(PACKETS).and_then(|c| c.inbox.pop_front()) {
            let word = |at: usize| m.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let half = |at: usize| word(at & !3) >> (8 * (at & 2)) & 0xFFFF;
            let port = |p: u32| if p == 0xFFFE { CONTROL } else { p };
            // two kinds of header
            let (kind, from, to, confirm, data) = match m.first() {
                Some(1) if m.len() >= 32 => {
                    let end = (32 + word(20) as usize).min(m.len());
                    (word(4), (word(8), word(12)), word(28), word(16) != 0, &m[32..end])
                }
                Some(3) if m.len() >= 16 => {
                    let skip = 16 + m[3] as usize;
                    let end = (skip + word(4) as usize).min(m.len());
                    (m[1] as u32, (half(8), port(half(10))), port(half(14)), m[2] & 1 != 0, m.get(skip..end).unwrap_or(&[]))
                }
                _ => continue,
            };
            match kind {
                2 => {
                    self.node = Some(from.0);
                    self.packet(2, CONTROL, (from.0, CONTROL), &words(&[2, 0, 0, 0, 0]));
                }
                1 if to == PARTS_PORT => {
                    if let Some(answer) = where_parts_are(data) {
                        self.packet(1, PARTS_PORT, from, &answer);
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

    // ------------------------------------------------------ its audio part

    /// Starts the audio part (Linux's fastrpc_init_create_static_process).
    /// `page`: 4096 bytes it reads the request from.
    fn start_audio_part(&mut self, page: usize) -> Result<(), String> {
        const PROCESS: u32 = 1234;
        let name = b"audiopd\0";
        let mut first = words(&[PROCESS, name.len() as u32, 1]);
        let mut pages = Vec::new();
        [HEAP.0, HEAP.1].iter().for_each(|v| pages.extend_from_slice(&v.to_le_bytes()));
        // three arguments: each has a place and a length, a number, and the
        // page it is in; they follow the list (which has room for more)
        let places = [512usize, 640, 768];
        let mut data = alloc::vec![0u8; 784];
        let put = |data: &mut [u8], at: usize, v: &[u64]| {
            v.iter().enumerate().for_each(|(i, v)| data[at + 8 * i..at + 8 * i + 8].copy_from_slice(&v.to_le_bytes()))
        };
        first.resize(12, 0);
        for (i, (at, d)) in places.into_iter().zip([first.as_slice(), name, pages.as_slice()]).enumerate() {
            let address = (page + at) as u64;
            put(&mut data, 16 * i, &[address, d.len() as u64]);
            data[48 + 8 * i..56 + 8 * i].copy_from_slice(&words(&[1, i as u32]));
            put(&mut data, 72 + 16 * i, &[(REQUESTS << 32 | address) & !0xFFF, 4096]);
            data[at..at + d.len()].copy_from_slice(d);
        }
        qcom::flush(page, 4096);
        zero(page, 4096);
        write_bytes(page, &data);
        qcom::flush(page, 4096);
        // to process 0 of it, from ours; method 8 with three arguments in
        let mut m = words(&[0, PROCESS]);
        m.extend_from_slice(&0x11u64.to_le_bytes());
        m.extend_from_slice(&words(&[1, 8 << 24 | 3 << 16]));
        m.extend_from_slice(&(REQUESTS << 32 | page as u64).to_le_bytes());
        m.extend_from_slice(&4096u64.to_le_bytes());
        if !self.send(START, &m, true) {
            return Err(String::from("the audio part cannot be asked to start"));
        }
        self.wait(5000, |a| !a.channels[START].inbox.is_empty());
        let answer = self.channels[START].inbox.pop_front().ok_or("the audio part does not start")?;
        match answer.get(8..12).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])) {
            Some(0) => Ok(()),
            result => Err(format!("the audio part does not start ({result:?})")),
        }
    }
}

/// The answer to "where is the part that does `service`" (Linux's
/// qcom_pd_mapper.c, and the phone's adsp*.jsn): the audio part and its
/// companions are in the processor itself.
fn where_parts_are(question: &[u8]) -> Option<Vec<u8>> {
    const PARTS: [(&str, &[&str]); 3] = [
        ("avs/audio", &["msm/adsp/audio_pd"]),
        ("tms/servreg", &["msm/adsp/audio_pd", "msm/adsp/root_pd", "msm/adsp/sensor_pd"]),
        ("tms/pdr_enabled", &["msm/adsp/root_pd"]),
    ];
    let half = |at: usize| question.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    if question.len() < 7 || question[0] != 0 {
        return None;
    }
    let (number, id, len) = (half(1), half(3), half(5) as usize);
    let mut fields = Vec::new();
    let mut rest = question.get(7..7 + len)?;
    while let [kind, l, h, tail @ ..] = rest {
        let len = u16::from_le_bytes([*l, *h]) as usize;
        let value = tail.get(..len)?;
        fields.push((*kind, value));
        rest = &tail[len..];
    }
    let field = |kind: u8| fields.iter().find(|f| f.0 == kind).map(|f| f.1);
    let mut body = Vec::new();
    let mut add = |kind: u8, value: &[u8]| {
        body.push(kind);
        body.extend_from_slice(&(value.len() as u16).to_le_bytes());
        body.extend_from_slice(value);
    };
    match id {
        0x21 => {
            let asked = field(1).unwrap_or(&[]);
            let asked = &asked[..asked.iter().position(|&b| b == 0).unwrap_or(asked.len())];
            let from = field(0x10).and_then(|v| Some(u32::from_le_bytes(v.get(..4)?.try_into().ok()?))).unwrap_or(0) as usize;
            let known = PARTS.iter().find(|p| p.0.as_bytes() == asked);
            let all = known.map_or(&[][..], |p| p.1);
            add(2, &[0; 4]);
            add(0x10, &(all.len() as u16).to_le_bytes());
            add(0x11, &1u16.to_le_bytes());
            if known.is_some() {
                let list = all.get(from..).unwrap_or(&[]);
                let mut e = alloc::vec![list.len() as u8];
                for name in list {
                    e.push(name.len() as u8);
                    e.extend_from_slice(name.as_bytes());
                    e.extend_from_slice(&74u32.to_le_bytes());
                    e.extend_from_slice(&[0; 5]);
                }
                add(0x12, &e);
            }
        }
        0x24 => add(2, &[0; 4]),
        _ => add(2, &[1, 0, 0x47, 0]),
    }
    let mut answer = alloc::vec![2];
    for v in [number, id, body.len() as u16] {
        answer.extend_from_slice(&v.to_le_bytes());
    }
    answer.extend_from_slice(&body);
    Some(answer)
}

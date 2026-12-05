// SPDX-License-Identifier: GPL-2.0-only
// Written with Linux's ath11k driver as the reference, which is under
// BSD-3-Clause-Clear (LICENSES/):
// Copyright (c) 2018-2019 The Linux Foundation. All rights reserved.
// Copyright (c) Qualcomm Technologies, Inc. and/or its subsidiaries.
//! Joining a Wi-Fi network: listening for access points, joining one, the
//! exchange of keys, and an address. Networks with WPA2 and a password
//! (CCMP) only, at the rates of 802.11a/g.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::radio::{self, Radio, channel, even, part, parts, word, write_bytes};
use super::wpss::{self, Wpss};
use super::{note, pause, words};
use crate::wpa::{self, Exchange, Step};
use crate::{cpu, dhcp};

/// our address: one nobody else has, as the phone's own is in a part of it
/// that tom-os does not read (2: made up, not a maker's)
pub const MAC: [u8; 6] = [0x02, 0x74, 0x6F, 0x6D, 0x6F, 3];
const EVERYBODY: [u8; 6] = [255; 6];
/// where the radio is used: which channels, how strongly
const COUNTRY: &[u8; 4] = b"JP\0\0";

// parameters of ourselves and of an access point
const SEND_FORMAT: u32 = 0x30;
const RECEIVE_FORMAT: u32 = 0x5B;
const ETHERNET: u32 = 2;
const AUTHORIZED: u32 = 3;
const ROUTING: u32 = 0x13;

#[derive(Clone, Copy, PartialEq)]
pub enum Safety {
    /// WPA2 with a password: what we can join
    Wpa2,
    Open,
    Other,
}

#[derive(Clone)]
pub struct Network {
    pub name: Vec<u8>,
    ap: [u8; 6],
    pub frequency: u32,
    /// decibels above the noise
    pub signal: u32,
    interval: u16,
    pub safety: Safety,
}

pub struct Link {
    pub network: Network,
    exchange: Exchange,
    dhcp: dhcp::Client,
    pub lost: Option<String>,
    checked: u64,
}

pub struct Station {
    pub wpss: Wpss,
    pub radio: Radio,
    pub networks: Vec<Network>,
    pub link: Option<Link>,
    /// a network has been joined, or tried to be
    pub used: bool,
}

/// A hardware address, as the firmware takes it.
fn address(mac: &[u8; 6]) -> Vec<u8> {
    [&mac[..], &[0, 0]].concat()
}

/// The elements of a frame's body.
fn elements(mut data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    while let [kind, len, rest @ ..] = data {
        let Some(value) = rest.get(..*len as usize) else { break };
        out.push((*kind, value));
        data = &rest[*len as usize..];
    }
    out
}

/// What a network asks for, from the element that says so.
fn safety(rsn: &[u8]) -> Safety {
    const CCMP: [u8; 4] = [0, 0x0F, 0xAC, 4];
    const PASSWORD: [u8; 4] = [0, 0x0F, 0xAC, 2];
    let check = || -> Option<bool> {
        let group = rsn.get(2..6)? == CCMP;
        let count = |at: usize| Some(u16::from_le_bytes([*rsn.get(at)?, *rsn.get(at + 1)?]) as usize);
        let n = count(6)?;
        let pairwise = rsn.get(8..8 + 4 * n)?.chunks(4).any(|c| c == CCMP);
        let at = 8 + 4 * n;
        let m = count(at)?;
        let password = rsn.get(at + 2..at + 2 + 4 * m)?.chunks(4).any(|c| c == PASSWORD);
        // (bit 6: it insists on protected management frames, which we have not)
        let insists = rsn.get(at + 2 + 4 * m).is_some_and(|c| c & 1 << 6 != 0);
        Some(group && pairwise && password && !insists)
    };
    if check() == Some(true) { Safety::Wpa2 } else { Safety::Other }
}

/// The frame in a message of the firmware's, and how strong it was.
fn management(event: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let parts = parts(event);
    let head = parts.first()?.1;
    let frame = parts.iter().find(|p| p.0 == 0x11)?.1;
    let frame = frame.get(..(word(head, 4) as usize).min(frame.len()))?;
    // (the channel's frequency; its number, in older firmware)
    let frequency = match (word(head, 16), word(head, 0)) {
        (0, 14) => 2484,
        (0, n @ 1..14) => 2407 + 5 * n,
        (0, n @ 36..178) => 5000 + 5 * n,
        (f, _) => f,
    };
    (frame.len() >= 24).then(|| (frame.to_vec(), word(head, 1), frequency))
}

/// A network from a beacon.
fn network(event: &[u8]) -> Option<Network> {
    let (frame, signal, frequency) = management(event)?;
    // (a frequency that cannot be would stop the firmware)
    let known = matches!(frequency, 2412..=2472 | 5180..=5720);
    if !matches!(frame[0], 0x80 | 0x50) || frame.len() < 36 || !known {
        return None;
    }
    let all = elements(&frame[36..]);
    let find = |kind| all.iter().find(|e| e.0 == kind).map(|e| e.1);
    let name = find(0).filter(|n| !n.is_empty() && n.len() <= 32 && n.iter().any(|&b| b != 0))?;
    Some(Network {
        name: name.to_vec(),
        ap: frame[16..22].try_into().ok()?,
        frequency,
        signal,
        interval: u16::from_le_bytes([frame[32], frame[33]]),
        safety: match find(48) {
            Some(rsn) => safety(rsn),
            None if frame[34] & 0x10 != 0 => Safety::Other,
            None => Safety::Open,
        },
    })
}

impl Station {
    /// Brings the radio up.
    pub fn start(scratch: usize, host: (usize, usize), memory: usize) -> Result<Station, String> {
        note("clock and supply");
        super::spmi::radio_on()?;
        note("firmware");
        let mut wpss = Wpss::start(scratch)?;
        note("its settings");
        let registers = wpss.prepare(host)?;
        note("radio");
        let radio = Radio::start(&mut wpss, registers, memory)?;
        note("country");
        let mut s = Station { wpss, radio, networks: Vec::new(), link: None, used: false };
        s.radio.command(radio::COUNTRY, &part(0x25F, &[&words(&[1]), &COUNTRY[..]].concat()));
        s.radio.wait(5000, "the channels", |e| matches!(e.0, radio::CHANNELS | radio::CHANNELS_OLD).then_some(()))?;
        // ourselves
        let streams = [part(0x19B, &words(&[1, 2, 2])), part(0x19B, &words(&[2, 2, 2]))].concat();
        let create = [words(&[0, 2, 0]), address(&MAC), words(&[2, 1, 0, 0])].concat();
        s.radio.command(radio::VDEV_CREATE, &[part(0x56, &create), part(0x12, &streams)].concat());
        for (what, value) in [(SEND_FORMAT, ETHERNET), (RECEIVE_FORMAT, ETHERNET)] {
            s.radio.command(radio::VDEV_PARAM, &part(0x5F, &words(&[0, what, value])));
        }
        // it must not sleep: it would miss what is sent to it
        for (what, value) in [(0, 0), (1, 1), (2, 0)] {
            s.radio.command(radio::PS_PARAM, &part(0x6D, &words(&[0, what, value])));
        }
        s.radio.command(radio::PS_MODE, &part(0x6C, &words(&[0, 0])));
        Ok(s)
    }

    /// Listens on all channels; what it hears is then in `networks`.
    pub fn scan(&mut self) -> Result<(), String> {
        let low = (0..13).map(|i| 2412 + 5 * i);
        let high = (0..8).map(|i| 5180 + 20 * i).chain((0..12).map(|i| 5500 + 20 * i));
        let channels: Vec<u32> = low.chain(high).collect();
        let count = channels.len() as u32;
        let list: Vec<u8> = channels.iter().flat_map(|&f| channel(f, true)).collect();
        self.radio.command(radio::SCAN_CHANNELS, &[part(0x4F, &words(&[count, 0, 1])), part(0x12, &list)].concat());
        // only listening (1), all the probes' names; 150 ms on each
        let mut scan = words(&[
            0xA000, 1, 0, 1, 0x1F, 50, 150, 50, 500, 0, 0, 0, 20_000, 5, 0x31, 0, count, 1, 0, 0, 0,
        ]);
        scan.resize(scan.len() + 48, 0);
        scan.extend(words(&[0, 0, 0, 40, 30, 0]));
        let parts_of_it = [
            part(0x4D, &scan),
            part(0x10, &words(&channels)),
            part(0x13, &[]),
            part(0x13, &address(&EVERYBODY)),
            part(0x11, &[]),
        ];
        self.radio.command(radio::START_SCAN, &parts_of_it.concat());
        let mut found: Vec<Network> = Vec::new();
        self.radio.wait(16_000, "the end of the scan", |(id, data)| {
            if *id == radio::MGMT {
                if let Some(n) = network(data) {
                    match found.iter_mut().find(|f| f.ap == n.ap) {
                        Some(f) if f.signal >= n.signal => {}
                        Some(f) => *f = n,
                        None => found.push(n),
                    }
                }
            }
            (*id == radio::SCAN && parts(data).first().is_some_and(|p| word(p.1, 0) == 2)).then_some(())
        })?;
        found.sort_by_key(|n| core::cmp::Reverse(n.signal));
        self.networks = found;
        Ok(())
    }

    /// The access point to use for a network: a strong one above 5 GHz (more
    /// room there) if there is one.
    pub fn choose(&self, name: &[u8]) -> Option<&Network> {
        let all = || self.networks.iter().filter(|n| n.name == name);
        all().find(|n| n.frequency > 3000 && n.signal >= 20).or_else(|| all().next())
    }

    fn peer(&mut self, ap: &[u8; 6], what: u32, value: u32) {
        let body = [words(&[0]), address(ap), words(&[what, value])].concat();
        self.radio.command(radio::PEER_PARAM, &part(0x64, &body));
    }

    fn rest(&mut self, ms: u64) {
        let end = cpu::time_ms() + ms;
        while cpu::time_ms() < end {
            self.radio.poll();
            pause();
        }
    }

    /// Sends a management frame until it is answered.
    fn ask(&mut self, n: &Network, frame: &[u8], answer: u8, what: &str) -> Result<Vec<u8>, String> {
        let mut result = Err(String::new());
        for _ in 0..3 {
            self.radio.manage(frame);
            result = self.radio.wait(1500, what, |(id, data)| {
                let frame = (*id == radio::MGMT).then(|| management(data)).flatten()?.0;
                (frame[0] == answer && frame[4..10] == MAC && frame[10..16] == n.ap && frame.len() >= 30).then_some(frame)
            });
            if result.is_ok() || wpss::crash().is_some() {
                break;
            }
        }
        result
    }

    /// Joins a network that has been heard.
    pub fn join(&mut self, n: &Network, master: [u8; 32]) -> Result<(), String> {
        self.used = true;
        let ap = n.ap;
        let low = n.frequency < 3000;
        self.radio.events.clear();
        self.radio.frames.clear();
        // (its frames may be answered at once on this channel, so it need
        // not only listen)
        let one = [part(0x4F, &words(&[1, 0, 1])), part(0x12, &channel(n.frequency, false))].concat();
        self.radio.command(radio::SCAN_CHANNELS, &one);
        self.rest(200);
        note("access point");
        let create = [words(&[0]), address(&ap), words(&[0])].concat();
        self.radio.command(radio::PEER_CREATE, &part(0x61, &create));
        self.rest(200);
        self.peer(&ap, ROUTING, 3);
        self.queues(&ap);
        self.rest(200);
        note(&format!("channel: {} MHz", n.frequency));
        let mut name = words(&[n.name.len() as u32]);
        name.extend_from_slice(&n.name);
        name.resize(36, 0);
        let start = [
            words(&[0, 0, n.interval as u32, 1, 1 << 3]),
            name,
            words(&[0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 0, 0]),
        ]
        .concat();
        let start = [part(0x58, &start), channel(n.frequency, false), part(0x12, &[])].concat();
        self.radio.command(radio::VDEV_START, &start);
        let status = self.radio.wait(5000, "the channel", |(id, data)| {
            (*id == radio::VDEV_STARTED).then(|| parts(data).first().map_or(1, |p| word(p.1, 3)))
        })?;
        if status != 0 {
            return Err(format!("channel refused ({status})"));
        }
        note("authentication");
        let head = |kind: u8, sequence: u8| {
            let mut f = Vec::from([kind, 0, 0x3C, 0]);
            f.extend_from_slice(&ap);
            f.extend_from_slice(&MAC);
            f.extend_from_slice(&ap);
            f.extend_from_slice(&[sequence, 0]);
            f
        };
        let mut frame = head(0xB0, 0);
        frame.extend_from_slice(&[0, 0, 1, 0, 0, 0]);
        let answer = self.ask(n, &frame, 0xB0, "the access point")?;
        let half = |f: &[u8], at: usize| u16::from_le_bytes([f[at], f[at + 1]]);
        if half(&answer, 28) != 0 {
            return Err(format!("the access point refuses us ({})", half(&answer, 28)));
        }
        note("association");
        // rates in 500 kbit/s: 802.11b's (in 2.4 GHz only), then 802.11a/g's
        const B: [u8; 4] = [0x82, 0x84, 0x8B, 0x96];
        const G: [u8; 8] = [12, 18, 24, 36, 48, 72, 96, 108];
        let mut frame = head(0x00, 0x10);
        frame.extend_from_slice(&if low { 0x0431u16 } else { 0x0011 }.to_le_bytes());
        frame.extend_from_slice(&[10, 0, 0, n.name.len() as u8]);
        frame.extend_from_slice(&n.name);
        if low {
            frame.extend_from_slice(&[1, 8]);
            frame.extend_from_slice(&B);
            frame.extend_from_slice(&[12, 24, 48, 108, 50, 4, 18, 36, 72, 96]);
        } else {
            frame.extend_from_slice(&[1, 8]);
            // (6, 12 and 24 Mbit/s are the basic ones)
            frame.extend(G.map(|r| if matches!(r, 12 | 24 | 48) { r | 0x80 } else { r }));
        }
        frame.extend_from_slice(&wpa::RSN);
        let answer = self.ask(n, &frame, 0x10, "the association")?;
        let (abilities, status, id) = (half(&answer, 24), half(&answer, 26), half(&answer, 28) & 0x3FFF);
        if status != 0 {
            return Err(format!("the access point does not take us ({status})"));
        }
        let rates: Vec<u8> = if low { [&B[..], &G].concat() } else { G.to_vec() };
        let mut body = address(&ap);
        // (flags: authenticated, keys to be exchanged)
        body.extend(words(&[0, 1, id as u32, 1 | 4, abilities as u32, 10, 0, 0, 0, 0, 1, 0]));
        body.extend(words(&[low as u32, 0, 0, rates.len() as u32, 0, 0]));
        body.resize(body.len() + 40 + 8 + 12 + 20, 0);
        let parts_of_it = [
            part(0x65, &body),
            part(0x11, &even(&rates)),
            part(0x11, &[]),
            part(0x66, &[0; 20]),
            part(0x12, &[]),
        ];
        self.radio.command(radio::PEER_ASSOC, &parts_of_it.concat());
        self.radio.wait(3000, "the firmware", |e| (e.0 == radio::ASSOC_NOTED).then_some(()))?;
        let up = [words(&[0, id as u32]), address(&ap), words(&[0, 0, 0, 0])].concat();
        self.radio.command(radio::VDEV_UP, &part(0x5C, &up));
        self.rest(50);
        self.peer(&ap, AUTHORIZED, 0);
        note("keys");
        let nonce = wpa::nonce(&master, crate::random::u64(), crate::random::u64());
        let mut exchange = Exchange::new(master, MAC, ap, nonce);
        self.exchange_keys(&ap, &mut exchange)?;
        note("address");
        let mut client = dhcp::Client::new(MAC, crate::random::u64() as u32);
        let end = cpu::time_ms() + 20_000;
        while client.lease().is_none() {
            if cpu::time_ms() > end {
                return Err(wpss::crash().unwrap_or_else(|| String::from("the network gives us no address")));
            }
            if crate::console::break_pending() {
                return Err(String::from("interrupted"));
            }
            if let Some(frame) = client.poll(cpu::time_ms()) {
                self.radio.send(&frame);
            }
            self.radio.poll();
            while let Some(frame) = self.radio.frames.pop_front() {
                client.input(&frame, cpu::time_ms());
            }
            pause();
        }
        self.link = Some(Link { network: n.clone(), exchange, dhcp: client, lost: None, checked: 0 });
        note("connected");
        Ok(())
    }

    /// Queues the radio puts received frames in order with.
    fn queues(&mut self, ap: &[u8; 6]) {
        let base = self.radio.memory + radio::QUEUES;
        for tid in 0..17u32 {
            let at = base + 0x400 * tid as usize;
            let class = [0, 1, 1, 0, 2, 2, 3, 3].get(tid as usize).copied().unwrap_or(0);
            let window = if tid == 16 { 1 } else { 2 };
            let info = 1 | 1 << 1 | class << 5 | ((window == 1) as u32) << 8 | (window - 1) << 11 | 1 << 25;
            write_bytes(at, &words(&[4 | 8 << 4 | 0xDD_BEEF << 8, tid, info, 0]));
            if tid != 16 {
                for (i, magic) in [0xAD_BEEF, 0xBD_BEEF, 0xCD_BEEF].into_iter().enumerate() {
                    write_bytes(at + 128 + 128 * i, &words(&[4 | 9 << 4 | magic << 8]));
                }
            }
            let body = [words(&[0]), address(ap), words(&[tid, at as u32, 0, tid, 1, 1])].concat();
            self.radio.command(radio::PEER_QUEUE, &part(0x225, &body));
        }
    }

    /// Takes the messages of the key exchange until there are keys.
    fn exchange_keys(&mut self, ap: &[u8; 6], exchange: &mut Exchange) -> Result<(), String> {
        let end = cpu::time_ms() + 12_000;
        let mut messages = 0;
        loop {
            if cpu::time_ms() > end {
                return Err(wpss::crash().unwrap_or_else(|| {
                    // (an access point that finds our check value wrong keeps silent)
                    String::from(if messages == 0 { "no keys from the access point" } else { "wrong password?" })
                }));
            }
            if crate::console::break_pending() {
                return Err(String::from("interrupted"));
            }
            self.radio.poll();
            while let Some((id, data)) = self.radio.events.pop_front() {
                if let Some(why) = ended(id, &data, ap) {
                    return Err(if messages > 0 { format!("wrong password? ({why})") } else { why });
                }
            }
            while let Some(frame) = self.radio.frames.pop_front() {
                if !is_key_message(&frame, ap) {
                    continue;
                }
                let Some(step) = exchange.message(&frame[14..]) else { continue };
                messages += 1;
                self.radio.send(&key_frame(ap, &step.reply));
                if step.pairwise.is_none() {
                    continue;
                }
                // the answer goes out before the key that would encrypt it
                self.rest(150);
                let expected = 1 + step.group.is_some() as usize;
                self.install(ap, &step);
                for _ in 0..expected {
                    let status = self.radio.wait(3000, "the keys", |(id, data)| {
                        (*id == radio::KEY_INSTALLED).then(|| parts(data).first().map_or(1, |p| word(p.1, 5)))
                    })?;
                    if status != 0 {
                        return Err(format!("the radio refuses a key ({status})"));
                    }
                }
                self.peer(ap, AUTHORIZED, 1);
                self.rest(100);
                return Ok(());
            }
            pause();
        }
    }

    /// Gives the radio the keys of a step.
    fn install(&mut self, ap: &[u8; 6], step: &Step) {
        let pairwise = step.pairwise.as_ref().map(|k| (0, 0, k, 0));
        let group = step.group.as_ref().map(|g| (g.index as u32, 1, &g.key, g.counter));
        for (index, flags, key, counter) in pairwise.into_iter().chain(group) {
            let mut body = [words(&[0]), address(ap), words(&[index, flags, 4])].concat();
            body.extend_from_slice(&counter.to_le_bytes());
            body.resize(body.len() + 48, 0);
            body.extend(words(&[16, 0, 0, 0, 0]));
            self.radio.command(radio::INSTALL_KEY, &[part(0x60, &body), part(0x11, key)].concat());
        }
    }

    // ------------------------------------------------- once we are joined

    /// The next frame for the network stack.
    pub fn receive(&mut self) -> Option<Vec<u8>> {
        self.link.as_ref()?;
        if self.radio.frames.is_empty() {
            self.radio.poll();
        }
        while let Some(frame) = self.radio.frames.pop_front() {
            if frame[6..12] == MAC {
                continue; // what we sent to everybody comes back
            }
            let Some(link) = &mut self.link else { break };
            let ap = link.network.ap;
            if is_key_message(&frame, &ap) {
                if let Some(step) = link.exchange.message(&frame[14..]) {
                    self.radio.send(&key_frame(&ap, &step.reply));
                    self.install(&ap, &step);
                }
            } else if frame[12..14] != [0x88, 0x8E] && !link.dhcp.input(&frame, cpu::time_ms()) {
                return Some(frame);
            }
        }
        None
    }

    /// Looks after the connection.
    pub fn look_after(&mut self) {
        let Some(link) = &mut self.link else { return };
        while let Some((id, data)) = self.radio.events.pop_front() {
            if let Some(why) = ended(id, &data, &link.network.ap) {
                link.lost.get_or_insert(why);
            }
        }
        let now = cpu::time_ms();
        if let Some(frame) = link.dhcp.poll(now).filter(|_| link.lost.is_none()) {
            self.radio.send(&frame);
        }
        if now - link.checked >= 200 {
            link.checked = now;
            self.wpss.poll();
            self.wpss.news.clear();
            if let Some(why) = wpss::crash() {
                link.lost.get_or_insert(why);
            }
        }
    }

    /// Our address, mask and router.
    pub fn lease(&self) -> Option<(u32, u32, u32)> {
        let l = self.link.as_ref()?.dhcp.lease()?;
        Some((l.ip, l.mask, l.router))
    }

    /// The name server it was given.
    pub fn dns(&self) -> Option<u32> {
        Some(self.link.as_ref()?.dhcp.lease()?.dns).filter(|&d| d != 0)
    }

    pub fn send(&mut self, frame: &[u8]) {
        if self.link.as_ref().is_some_and(|l| l.lost.is_none()) {
            self.radio.send(frame);
        }
    }
}

fn is_key_message(frame: &[u8], ap: &[u8; 6]) -> bool {
    frame.len() > 14 && frame[..6] == MAC && frame[6..12] == *ap && frame[12..14] == [0x88, 0x8E]
}

fn key_frame(ap: &[u8; 6], message: &[u8]) -> Vec<u8> {
    [&ap[..], &MAC, &[0x88, 0x8E], message].concat()
}

/// Why the connection is over, if an event says so.
fn ended(id: u32, data: &[u8], ap: &[u8; 6]) -> Option<String> {
    match id {
        radio::MGMT => {
            let (frame, ..) = management(data)?;
            let to_us = frame[4..10] == MAC || frame[4..10] == EVERYBODY;
            let over = matches!(frame[0], 0xA0 | 0xC0) && frame[10..16] == *ap && to_us;
            let reason = frame.get(24..26).map_or(0, |r| u16::from_le_bytes([r[0], r[1]]));
            over.then(|| format!("the access point ended the connection ({reason})"))
        }
        radio::KICKED_OUT => Some(String::from("the access point does not answer")),
        radio::ROAM if parts(data).first().is_some_and(|p| word(p.1, 1) == 2) => {
            Some(String::from("the access point is gone"))
        }
        _ => None,
    }
}

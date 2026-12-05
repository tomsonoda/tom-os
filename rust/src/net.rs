// SPDX-License-Identifier: GPL-2.0-only
//! Ethernet, ARP and IPv4 (static address, no fragmentation).
//!
//! All network state lives in one `Net` value. Code that works on it never
//! waits; the functions that wait (`resolve` here, the calls in `tcp`) take
//! it for short steps and idle in between, which is when received frames
//! are processed.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use crate::rt::KCell;
use crate::{cpu, mem, sched};
use crate::tcp::Tcp;
use crate::virtio_net::VirtioNet;

const ETH_ARP: u16 = 0x0806;
const ETH_IP: u16 = 0x0800;
const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetError {
    Timeout,
    Break,
    Reset,
    NoDevice,
    Protocol,
    Busy,
    /// what TLS found wrong
    Tls(&'static str),
}

impl NetError {
    pub fn text(self) -> &'static str {
        match self {
            NetError::Timeout => "timed out",
            NetError::Break => "interrupted",
            NetError::Reset => "connection reset",
            NetError::NoDevice => "no network device",
            NetError::Protocol => "protocol error",
            NetError::Busy => "the network is busy with another request",
            NetError::Tls(why) => why,
        }
    }
}

/// A network card.
pub trait Card {
    /// What it is and how it is doing, for /info.
    fn describe(&self) -> String;
    fn mac(&self) -> [u8; 6];
    /// Sends one Ethernet frame given in pieces.
    fn send(&mut self, parts: &[&[u8]]);
    /// Copies the next received frame into `frame`; false if there is none.
    fn receive(&mut self, frame: &mut Vec<u8>) -> bool;
    /// Called after a round of `receive`.
    fn receive_done(&mut self) {}
    /// Our address, mask and router on it, if it finds them out itself.
    fn lease(&self) -> Option<(u32, u32, u32)> {
        None
    }
    /// The name server its network gave, if it finds that out itself.
    fn dns(&self) -> Option<u32> {
        None
    }
    /// May a debugger be at its other end? (A cable; see `arch`.)
    fn debugger(&self) -> bool {
        false
    }
}

/// A network card with our place on its network.
struct Port {
    card: Box<dyn Card>,
    mac: [u8; 6],
    ip: u32,
    mask: u32,
    router: u32,
}

pub fn now() -> u64 {
    cpu::time_ms()
}

/// The caller is waiting: lets other threads run (they poll the network).
pub fn idle() {
    sched::idle()
}

pub fn get16(p: &[u8]) -> u16 {
    u16::from_be_bytes([p[0], p[1]])
}
pub fn get32(p: &[u8]) -> u32 {
    u32::from_be_bytes([p[0], p[1], p[2], p[3]])
}
pub fn put16(p: &mut [u8], v: u16) {
    p[..2].copy_from_slice(&v.to_be_bytes());
}
pub fn put32(p: &mut [u8], v: u32) {
    p[..4].copy_from_slice(&v.to_be_bytes());
}

/// Internet checksum, part one: adds 16-bit words. `data` must have an even
/// length unless it is the last piece.
pub fn sum(mut acc: u32, data: &[u8]) -> u32 {
    let mut words = data.chunks_exact(2);
    for w in &mut words {
        acc = acc.wrapping_add(u16::from_be_bytes([w[0], w[1]]) as u32);
    }
    if let [last] = words.remainder() {
        acc = acc.wrapping_add((*last as u32) << 8);
    }
    acc
}

/// Part two: folds the sum into the checksum.
pub fn fold(mut acc: u32) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xFFFF) + (acc >> 16);
    }
    !(acc as u16)
}

fn pseudo_udp(src: u32, dst: u32, len: usize) -> u32 {
    let mut ph = [0u8; 12];
    put32(&mut ph[0..], src);
    put32(&mut ph[4..], dst);
    ph[9] = PROTO_UDP;
    put16(&mut ph[10..], len as u16);
    sum(0, &ph)
}

/// "a.b.c.d"
pub fn fmt_ip(ip: u32) -> alloc::string::String {
    alloc::format!("{}.{}.{}.{}", ip >> 24, ip >> 16 & 255, ip >> 8 & 255, ip & 255)
}

pub fn parse_ip(s: &str) -> Option<u32> {
    let mut parts = s.split('.');
    let mut ip = 0u32;
    for _ in 0..4 {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        ip = ip << 8 | part.parse::<u8>().ok()? as u32;
    }
    parts.next().is_none().then_some(ip)
}

/// The one port datagrams are taken at (share.rs); none if 0.
struct Udp {
    port: u16,
    /// one address outside our networks that may be talked to (a name
    /// server), or 0
    peer: u32,
    /// from where (address and port), and what
    arrived: VecDeque<(u32, u16, Vec<u8>)>,
}

/// Datagrams waiting to be taken; more are dropped.
const UDP_QUEUE: usize = 32;

pub(crate) struct Net {
    /// the one at the end leads to the rest of the world
    ports: Vec<Port>,
    arp: [(u32, [u8; 6]); 8],
    arp_next: usize,
    ident: u16,
    /// the frame being processed; kept to reuse its memory
    frame: Vec<u8>,
    pub tcp: Tcp,
    udp: Udp,
}

pub(crate) static NET: KCell<Net> = KCell::new(Net {
    ports: Vec::new(),
    arp: [(0, [0; 6]); 8],
    arp_next: 0,
    ident: 0,
    frame: Vec::new(),
    tcp: Tcp::new(),
    udp: Udp { port: 0, peer: 0, arrived: VecDeque::new() },
});

impl Net {
    pub fn up(&self) -> bool {
        !self.ports.is_empty()
    }

    /// Our address where packets for `dst` leave.
    pub fn source(&self, dst: u32) -> u32 {
        self.way(dst).map_or(0, |(port, _)| self.ports[port].ip)
    }

    fn eth_send(&mut self, port: usize, dst: &[u8; 6], ethertype: u16, a: &[u8], b: &[u8], c: &[u8]) {
        let Some(port) = self.ports.get_mut(port) else { return };
        let mut head = [0u8; 14];
        head[..6].copy_from_slice(dst);
        head[6..12].copy_from_slice(&port.mac);
        put16(&mut head[12..], ethertype);
        port.card.send(&[&head, a, b, c]);
    }

    // ---------------------------------------------------------------- ARP

    fn arp_learn(&mut self, ip: u32, mac: [u8; 6]) {
        if let Some(e) = self.arp.iter_mut().find(|e| e.0 == ip) {
            e.1 = mac;
        } else {
            self.arp[self.arp_next] = (ip, mac);
            self.arp_next = (self.arp_next + 1) % self.arp.len();
        }
    }

    fn arp_lookup(&self, ip: u32) -> Option<[u8; 6]> {
        self.arp.iter().find(|e| e.0 == ip && ip != 0).map(|e| e.1)
    }

    fn arp_send(&mut self, port: usize, op: u16, dst_mac: &[u8; 6], target_mac: &[u8; 6], target_ip: u32) {
        let Some((mac, ip)) = self.ports.get(port).map(|p| (p.mac, p.ip)) else { return };
        let mut p = [0u8; 28];
        put16(&mut p[0..], 1);
        put16(&mut p[2..], ETH_IP);
        p[4] = 6;
        p[5] = 4;
        put16(&mut p[6..], op);
        p[8..14].copy_from_slice(&mac);
        put32(&mut p[14..], ip);
        p[18..24].copy_from_slice(target_mac);
        put32(&mut p[24..], target_ip);
        self.eth_send(port, dst_mac, ETH_ARP, &p, &[], &[]);
    }

    fn arp_request(&mut self, port: usize, ip: u32) {
        self.arp_send(port, 1, &[255; 6], &[0; 6], ip);
    }

    fn arp_input(&mut self, port: usize, p: &[u8]) {
        if p.len() < 28 || get16(p) != 1 || get16(&p[2..]) != ETH_IP {
            return;
        }
        let op = get16(&p[6..]);
        let (sender, target) = (get32(&p[14..]), get32(&p[24..]));
        let mut sender_mac = [0u8; 6];
        sender_mac.copy_from_slice(&p[8..14]);
        if sender != 0 {
            self.arp_learn(sender, sender_mac);
        }
        if op == 1 && target == self.ports[port].ip {
            self.arp_send(port, 2, &sender_mac, &sender_mac, sender);
        }
    }

    // --------------------------------------------------------------- IPv4

    /// The card packets for `dst` leave by, and where they go on its network.
    fn way(&self, dst: u32) -> Option<(usize, u32)> {
        if let Some(i) = self.ports.iter().rposition(|p| p.ip != 0 && (dst ^ p.ip) & p.mask == 0) {
            return Some((i, dst));
        }
        let last = self.ports.len().checked_sub(1)?;
        Some((last, self.ports[last].router))
    }

    /// Sends one packet, its payload given in two pieces. If the hardware
    /// address of the next hop is not known yet, the packet is dropped and
    /// the address is asked for: like any lost packet, TCP sends it again.
    pub fn ip_send(&mut self, dst: u32, proto: u8, a: &[u8], b: &[u8]) -> Result<(), NetError> {
        let (port, hop) = self.way(dst).ok_or(NetError::NoDevice)?;
        let len = a.len() + b.len();
        if len > 1500 {
            return Err(NetError::Protocol);
        }
        let Some(mac) = self.arp_lookup(hop) else {
            self.arp_request(port, hop);
            return Ok(());
        };
        let h = self.ip_head(port, dst, proto, len);
        self.eth_send(port, &mac, ETH_IP, &h, a, b);
        Ok(())
    }

    fn ip_head(&mut self, port: usize, dst: u32, proto: u8, len: usize) -> [u8; 20] {
        self.ident = self.ident.wrapping_add(1);
        let mut h = [0u8; 20];
        h[0] = 0x45;
        put16(&mut h[2..], (len + 20) as u16);
        put16(&mut h[4..], self.ident);
        put16(&mut h[6..], 0x4000); // don't fragment
        h[8] = 64;
        h[9] = proto;
        put32(&mut h[12..], self.ports[port].ip);
        put32(&mut h[16..], dst);
        let check = fold(sum(0, &h));
        put16(&mut h[10..], check);
        h
    }

    fn ip_input(&mut self, port: usize, p: &[u8]) {
        if p.len() < 20 || p[0] >> 4 != 4 {
            return;
        }
        let header = (p[0] & 15) as usize * 4;
        let total = get16(&p[2..]) as usize;
        if header < 20 || total < header || total > p.len() {
            return;
        }
        let to = get32(&p[16..]);
        let (ip, mask) = (self.ports[port].ip, self.ports[port].mask);
        // (what is sent to everybody is for the port datagrams are taken at)
        let everybody = p[9] == PROTO_UDP && self.udp.port != 0 && ip != 0 && (to == u32::MAX || to == ip | !mask);
        if to != ip && !everybody {
            return;
        }
        if get16(&p[6..]) & 0x3FFF != 0 {
            return; // fragments are not supported
        }
        let (from, data) = (get32(&p[12..]), &p[header..total]);
        match p[9] {
            PROTO_TCP => self.tcp_input(from, data),
            PROTO_ICMP => self.icmp_input(from, data),
            PROTO_UDP => self.udp_input(port, from, to, data),
            _ => {}
        }
    }

    /// Answers "ping".
    fn icmp_input(&mut self, from: u32, p: &[u8]) {
        if p.len() >= 8 && p[0] == 8 && fold(sum(0, p)) == 0 {
            let mut reply = p.to_vec();
            (reply[0], reply[2], reply[3]) = (0, 0, 0);
            let check = fold(sum(0, &reply));
            put16(&mut reply[2..], check);
            let _ = self.ip_send(from, PROTO_ICMP, &reply, &[]);
        }
    }

    /// Datagrams are expected at the port that is open, if one is, from the
    /// same network; and from a debugger, from the other end of a cable (only
    /// if the kernel was started with debug=1).
    fn udp_input(&mut self, at: usize, from: u32, to: u32, p: &[u8]) {
        if self.udp.port != 0 && p.len() >= 8 && get16(&p[2..]) == self.udp.port {
            let len = get16(&p[4..]) as usize;
            let near = self.ports.get(at).is_some_and(|q| q.ip != 0 && from != q.ip && (from ^ q.ip) & q.mask == 0)
                || (from == self.udp.peer && from != 0);
            let whole = (8..=p.len()).contains(&len);
            // (no checksum is allowed, but ours always have one)
            if near && whole && get16(&p[6..]) != 0 && fold(sum(pseudo_udp(from, to, len), &p[..len])) == 0 && self.udp.arrived.len() < UDP_QUEUE {
                self.udp.arrived.push_back((from, get16(p), p[8..len].to_vec()));
            }
            return;
        }
        let cable = self.ports.get(at).is_some_and(|q| q.card.debugger() && (from ^ q.ip) & q.mask == 0);
        if p.len() < 8 || !cable {
            return;
        }
        let (port, to, len) = (get16(p), get16(&p[2..]), get16(&p[4..]) as usize);
        if len < 8 || len > p.len() {
            return;
        }
        if let Some(answer) = crate::arch::debug_request(to, &p[8..len]) {
            let mut h = [0u8; 8];
            put16(&mut h[0..], to);
            put16(&mut h[2..], port);
            put16(&mut h[4..], 8 + answer.len() as u16);
            let _ = self.ip_send(from, PROTO_UDP, &h, &answer);
        }
    }

    /// Sends a datagram from the open port; to everybody near, if `dst` is
    /// the address for that.
    fn udp_send(&mut self, dst: u32, port: u16, data: &[u8]) {
        self.udp_send_from(self.udp.port, dst, port, data)
    }

    /// The same from port `from`, which need not be open (nothing comes
    /// back to it).
    fn udp_send_from(&mut self, from: u16, dst: u32, port: u16, data: &[u8]) {
        if from == 0 || data.len() > 1400 {
            return;
        }
        let head = |source: u32, to: u32| {
            let mut h = [0u8; 8];
            put16(&mut h[0..], from);
            put16(&mut h[2..], port);
            put16(&mut h[4..], 8 + data.len() as u16);
            let check = fold(sum(sum(pseudo_udp(source, to, 8 + data.len()), &h), data));
            put16(&mut h[6..], if check == 0 { 0xFFFF } else { check });
            h
        };
        if dst != u32::MAX {
            // (only to our own networks, and the one peer)
            if self.ports.iter().any(|p| p.ip != 0 && (dst ^ p.ip) & p.mask == 0) || (dst == self.udp.peer && dst != 0) {
                let h = head(self.source(dst), dst);
                let _ = self.ip_send(dst, PROTO_UDP, &h, data);
            }
            return;
        }
        for i in 0..self.ports.len() {
            let ip = self.ports[i].ip;
            if ip != 0 {
                let h = head(ip, dst);
                let ip_head = self.ip_head(i, dst, PROTO_UDP, 8 + data.len());
                self.eth_send(i, &[255; 6], ETH_IP, &ip_head, &h, data);
            }
        }
    }

    fn frame_input(&mut self, port: usize, f: &[u8]) {
        if f.len() < 14 {
            return;
        }
        match get16(&f[12..]) {
            ETH_ARP => self.arp_input(port, &f[14..]),
            ETH_IP => self.ip_input(port, &f[14..]),
            _ => {}
        }
    }

    fn poll(&mut self) {
        let mut frame = core::mem::take(&mut self.frame);
        for port in 0..self.ports.len() {
            while self.ports[port].card.receive(&mut frame) {
                crate::random::event(frame.len() as u64);
                self.frame_input(port, &frame);
            }
            let p = &mut self.ports[port];
            p.card.receive_done();
            if let Some(lease) = p.card.lease() {
                if lease != (p.ip, p.mask, p.router) {
                    (p.ip, p.mask, p.router) = lease;
                    self.arp = [(0, [0; 6]); 8];
                }
            }
        }
        self.frame = frame;
    }
}

/// Processes the frames that have arrived. Called from the scheduler's tick
/// and by code that waits for the network.
pub fn poll() {
    // If the state is in use we are inside one of its steps: skip, the next
    // tick comes soon.
    NET.try_with(Net::poll);
}

/// Starts taking datagrams at `port`; false if one is open already.
pub fn udp_open(port: u16) -> bool {
    NET.with(|n| {
        let free = n.udp.port == 0;
        if free {
            n.udp = Udp { port, peer: 0, arrived: VecDeque::new() };
        }
        free
    })
}

pub fn udp_close() {
    NET.with(|n| n.udp = Udp { port: 0, peer: 0, arrived: VecDeque::new() });
}

/// The next datagram: from where (address and port), and what.
pub fn udp_take() -> Option<(u32, u16, Vec<u8>)> {
    poll();
    NET.with(|n| n.udp.arrived.pop_front())
}

pub fn udp_send(dst: u32, port: u16, data: &[u8]) {
    NET.with(|n| n.udp_send(dst, port, data))
}

/// Sends a datagram from port `from` without taking datagrams there.
pub fn udp_send_from(from: u16, dst: u32, port: u16, data: &[u8]) {
    NET.with(|n| n.udp_send_from(from, dst, port, data))
}

/// Lets datagrams go to and come from `peer`, outside our networks, at the
/// open port (until it is closed).
pub fn udp_peer(peer: u32) {
    NET.with(|n| n.udp.peer = peer)
}

pub fn up() -> bool {
    NET.with(|n| n.up())
}

/// Name servers to ask, the likeliest first: the one the network gave,
/// the router (which often is one), and QEMU's.
pub fn name_servers() -> Vec<u32> {
    NET.with(|n| {
        let mut out = Vec::new();
        if let Some(p) = n.ports.last() {
            out.extend(p.card.dns());
            if p.router != 0 {
                out.push(p.router);
            }
            if p.ip & 0xFFFF_FF00 == 0x0A00_0200 {
                out.push(0x0A00_0203); // 10.0.2.3
            }
        }
        out.dedup();
        out
    })
}

/// Every card: what it is and how it is doing, its hardware address and our
/// IP address.
pub fn cards() -> Vec<(String, [u8; 6], u32)> {
    NET.with(|n| n.ports.iter().rev().map(|p| (p.card.describe(), p.mac, p.ip)).collect())
}

/// Removes the card of this hardware address.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn remove_card(mac: [u8; 6]) {
    NET.with(|n| {
        n.ports.retain(|p| p.mac != mac);
        n.arp = [(0, [0; 6]); 8];
    });
}

/// Adds a card that has found out its addresses; it becomes the way to the
/// rest of the world. One of the same hardware address is replaced.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn add_card(card: Box<dyn Card>) {
    let (mac, (ip, mask, router)) = (card.mac(), card.lease().unwrap_or((0, 0, 0)));
    NET.with(|n| {
        n.ports.retain(|p| p.mac != mac);
        n.ports.push(Port { card, mac, ip, mask, router });
        n.arp = [(0, [0; 6]); 8];
    });
}

/// Finds the hardware address packets for `dst` go to, asking on the
/// network if needed, so that the first packet is not lost.
pub fn resolve(dst: u32) -> Result<(), NetError> {
    let (port, hop) = NET.with(|n| n.way(dst)).ok_or(NetError::NoDevice)?;
    let known = || NET.with(|n| n.arp_lookup(hop).is_some());
    for _ in 0..3 {
        if known() {
            return Ok(());
        }
        NET.with(|n| n.arp_request(port, hop));
        let end = now() + 500;
        while now() < end && !known() {
            poll();
            idle();
        }
    }
    if known() { Ok(()) } else { Err(NetError::Timeout) }
}

/// Sets the addresses (QEMU user-mode networking by default; ip= gw= mask=
/// on the kernel command line override them) and starts the network card.
pub fn init() {
    let setting = |key: &str, default: u32| mem::arg(key).and_then(|v| parse_ip(&v)).unwrap_or(default);
    let ip = setting("ip", 0x0A00_020F); // 10.0.2.15
    let gateway = setting("gw", 0x0A00_0202); // 10.0.2.2
    let netmask = setting("mask", 0xFFFF_FF00);
    let nic = match VirtioNet::find() {
        Some(nic) => Some(Box::new(nic) as Box<dyn Card>),
        None => crate::arch::network_card(ip, gateway, netmask),
    };
    if let Some(card) = nic {
        let mac = card.mac();
        NET.with(|n| n.ports.push(Port { card, mac, ip, mask: netmask, router: gateway }));
    }
}

//! Ethernet, ARP and IPv4 (static address, no fragmentation).
//!
//! All network state lives in one `Net` value. Code that works on it never
//! waits; the functions that wait (`resolve` here, the calls in `tcp`) take
//! it for short steps and idle in between, which is when received frames
//! are processed.

use alloc::boxed::Box;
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

pub(crate) struct Net {
    nic: Option<Box<dyn Card>>,
    mac: [u8; 6],
    pub ip: u32,
    gateway: u32,
    netmask: u32,
    arp: [(u32, [u8; 6]); 8],
    arp_next: usize,
    ident: u16,
    /// the frame being processed; kept to reuse its memory
    frame: Vec<u8>,
    pub tcp: Tcp,
}

pub(crate) static NET: KCell<Net> = KCell::new(Net {
    nic: None,
    mac: [0; 6],
    ip: 0,
    gateway: 0,
    netmask: 0,
    arp: [(0, [0; 6]); 8],
    arp_next: 0,
    ident: 0,
    frame: Vec::new(),
    tcp: Tcp::new(),
});

impl Net {
    pub fn up(&self) -> bool {
        self.nic.is_some()
    }

    fn eth_send(&mut self, dst: &[u8; 6], ethertype: u16, a: &[u8], b: &[u8], c: &[u8]) {
        let mut head = [0u8; 14];
        head[..6].copy_from_slice(dst);
        head[6..12].copy_from_slice(&self.mac);
        put16(&mut head[12..], ethertype);
        if let Some(nic) = &mut self.nic {
            nic.send(&[&head, a, b, c]);
        }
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

    fn arp_send(&mut self, op: u16, dst_mac: &[u8; 6], target_mac: &[u8; 6], target_ip: u32) {
        let mut p = [0u8; 28];
        put16(&mut p[0..], 1);
        put16(&mut p[2..], ETH_IP);
        p[4] = 6;
        p[5] = 4;
        put16(&mut p[6..], op);
        p[8..14].copy_from_slice(&self.mac);
        put32(&mut p[14..], self.ip);
        p[18..24].copy_from_slice(target_mac);
        put32(&mut p[24..], target_ip);
        self.eth_send(dst_mac, ETH_ARP, &p, &[], &[]);
    }

    fn arp_request(&mut self, ip: u32) {
        self.arp_send(1, &[255; 6], &[0; 6], ip);
    }

    fn arp_input(&mut self, p: &[u8]) {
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
        if op == 1 && target == self.ip {
            self.arp_send(2, &sender_mac, &sender_mac, sender);
        }
    }

    // --------------------------------------------------------------- IPv4

    /// Where packets for `dst` go on the local network.
    fn next_hop(&self, dst: u32) -> u32 {
        if (dst ^ self.ip) & self.netmask != 0 { self.gateway } else { dst }
    }

    /// Sends one packet, its payload given in two pieces. If the hardware
    /// address of the next hop is not known yet, the packet is dropped and
    /// the address is asked for: like any lost packet, TCP sends it again.
    pub fn ip_send(&mut self, dst: u32, proto: u8, a: &[u8], b: &[u8]) -> Result<(), NetError> {
        if !self.up() {
            return Err(NetError::NoDevice);
        }
        let len = a.len() + b.len();
        if len > 1500 {
            return Err(NetError::Protocol);
        }
        let hop = self.next_hop(dst);
        let Some(mac) = self.arp_lookup(hop) else {
            self.arp_request(hop);
            return Ok(());
        };
        self.ident = self.ident.wrapping_add(1);
        let mut h = [0u8; 20];
        h[0] = 0x45;
        put16(&mut h[2..], (len + 20) as u16);
        put16(&mut h[4..], self.ident);
        put16(&mut h[6..], 0x4000); // don't fragment
        h[8] = 64;
        h[9] = proto;
        put32(&mut h[12..], self.ip);
        put32(&mut h[16..], dst);
        let check = fold(sum(0, &h));
        put16(&mut h[10..], check);
        self.eth_send(&mac, ETH_IP, &h, a, b);
        Ok(())
    }

    fn ip_input(&mut self, p: &[u8]) {
        if p.len() < 20 || p[0] >> 4 != 4 {
            return;
        }
        let header = (p[0] & 15) as usize * 4;
        let total = get16(&p[2..]) as usize;
        if header < 20 || total < header || total > p.len() {
            return;
        }
        if get32(&p[16..]) != self.ip {
            return;
        }
        if get16(&p[6..]) & 0x3FFF != 0 {
            return; // fragments are not supported
        }
        let (from, data) = (get32(&p[12..]), &p[header..total]);
        match p[9] {
            PROTO_TCP => self.tcp_input(from, data),
            PROTO_ICMP => self.icmp_input(from, data),
            PROTO_UDP => self.udp_input(from, data),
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

    /// The only datagrams expected are a debugger's, from the local network
    /// (and only if the kernel was started with debug=1).
    fn udp_input(&mut self, from: u32, p: &[u8]) {
        if p.len() < 8 || (from ^ self.ip) & self.netmask != 0 {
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

    fn frame_input(&mut self, f: &[u8]) {
        if f.len() < 14 {
            return;
        }
        match get16(&f[12..]) {
            ETH_ARP => self.arp_input(&f[14..]),
            ETH_IP => self.ip_input(&f[14..]),
            _ => {}
        }
    }

    fn poll(&mut self) {
        let mut frame = core::mem::take(&mut self.frame);
        while self.nic.as_mut().is_some_and(|nic| nic.receive(&mut frame)) {
            self.frame_input(&frame);
        }
        if let Some(nic) = &mut self.nic {
            nic.receive_done();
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

pub fn up() -> bool {
    NET.with(|n| n.up())
}

/// What the card is and how it is doing, if there is one.
pub fn describe() -> Option<String> {
    NET.with(|n| n.nic.as_ref().map(|nic| nic.describe()))
}

/// The card's hardware address and our IP address, if there is a card.
pub fn address() -> Option<([u8; 6], u32)> {
    NET.with(|n| n.up().then_some((n.mac, n.ip)))
}

/// Finds the hardware address packets for `dst` go to, asking on the
/// network if needed, so that the first packet is not lost.
pub fn resolve(dst: u32) -> Result<(), NetError> {
    let known = || NET.with(|n| n.arp_lookup(n.next_hop(dst)).is_some());
    if !up() {
        return Err(NetError::NoDevice);
    }
    for _ in 0..3 {
        if known() {
            return Ok(());
        }
        NET.with(|n| n.arp_request(n.next_hop(dst)));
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
    NET.with(|n| {
        (n.ip, n.gateway, n.netmask) = (ip, gateway, netmask);
        if let Some(nic) = nic {
            n.mac = nic.mac();
            n.nic = Some(nic);
        }
    });
}

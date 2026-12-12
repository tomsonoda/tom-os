// SPDX-License-Identifier: GPL-2.0-only
//! DHCP: a server that hands the computer at the other end of a USB cable
//! its address (it names no router and no name server, so the computer
//! keeps using its other networks for everything else), and a client that
//! asks for an address of our own on a Wi-Fi network.
#![cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]

use alloc::vec::Vec;

const HEAD: usize = 14 + 20 + 8; // Ethernet, IPv4, UDP
const BOOTP: usize = 236;
const MAGIC: [u8; 4] = [99, 130, 83, 99];

fn option<'a>(options: &'a [u8], wanted: u8) -> Option<&'a [u8]> {
    let mut at = 0;
    loop {
        match *options.get(at)? {
            0 => at += 1,
            255 => return None,
            code => {
                let len = *options.get(at + 1)? as usize;
                let value = options.get(at + 2..at + 2 + len)?;
                if code == wanted {
                    return Some(value);
                }
                at += 2 + len;
            }
        }
    }
}

/// Fills in a frame's lengths and IP checksum (UDP needs none).
fn finish(out: &mut [u8]) {
    let ip_len = (out.len() - 14) as u16;
    out[16..18].copy_from_slice(&ip_len.to_be_bytes());
    out[38..40].copy_from_slice(&(ip_len - 20).to_be_bytes());
    let sum: u32 = out[14..34].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as u32).sum();
    let sum = (sum & 0xFFFF) + (sum >> 16);
    let sum = !((sum & 0xFFFF) + (sum >> 16)) as u16;
    out[24..26].copy_from_slice(&sum.to_be_bytes());
}

/// Is this Ethernet frame for a DHCP server?
pub fn is_request(frame: &[u8]) -> bool {
    frame.len() >= HEAD + BOOTP + 4
        && frame[12..14] == [8, 0]
        && frame[14] == 0x45
        && frame[23] == 17
        && frame[36..38] == [0, 67]
        && frame[HEAD] == 1
        && frame[HEAD + BOOTP..HEAD + BOOTP + 4] == MAGIC
}

/// The answer to a frame that `is_request`, if it calls for one: the
/// client gets the address `client` from us (`mac`, `server`).
pub fn answer(frame: &[u8], mac: [u8; 6], server: u32, client: u32, mask: u32) -> Option<Vec<u8>> {
    let request = &frame[HEAD..];
    let options = &request[BOOTP + 4..];
    let (server, client, mask) = (server.to_be_bytes(), client.to_be_bytes(), mask.to_be_bytes());
    if option(options, 54).is_some_and(|s| s != server) {
        return None; // it talks to another server
    }
    let kind = match *option(options, 53)?.first()? {
        1 => 2, // discover: offer
        3 => {
            // request: for our address (in an option, or already in use)?
            let wanted = option(options, 50).unwrap_or(&request[12..16]);
            if wanted == client { 5 } else { 6 }
        }
        8 => 5, // inform
        _ => return None,
    };
    let mut out = Vec::with_capacity(HEAD + 300);
    // Ethernet
    out.extend_from_slice(&frame[6..12]);
    out.extend_from_slice(&mac);
    out.extend_from_slice(&[8, 0]);
    // IPv4 and UDP (lengths and the IP checksum follow; UDP needs none)
    out.extend_from_slice(&[0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0]);
    out.extend_from_slice(&server);
    out.extend_from_slice(&[255; 4]);
    out.extend_from_slice(&[0, 67, 0, 68, 0, 0, 0, 0]);
    // BOOTP: an answer with the request's identification and client
    out.extend_from_slice(&[2, 1, 6, 0]);
    out.extend_from_slice(&request[4..8]);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&request[10..16]); // flags, the client's present address
    out.extend_from_slice(if kind == 6 { &[0; 4] } else { &client });
    out.extend_from_slice(&server);
    out.extend_from_slice(&request[24..44]); // relay, the client's hardware address
    out.resize(HEAD + BOOTP, 0);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&[53, 1, kind, 54, 4]);
    out.extend_from_slice(&server);
    if kind != 6 {
        out.extend_from_slice(&[51, 4, 0, 1, 0x51, 0x80, 1, 4]); // for a day; the mask
        out.extend_from_slice(&mask);
    }
    out.push(255);
    out.resize(out.len().max(HEAD + 300), 0);
    finish(&mut out);
    Some(out)
}

// ------------------------------------------------------------- the client

/// The address we have been given.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Lease {
    pub ip: u32,
    pub mask: u32,
    pub router: u32,
    /// the first name server it gave, if any
    pub dns: u32,
    server: u32,
    seconds: u32,
}

pub struct Client {
    mac: [u8; 6],
    id: u32,
    /// offered, or ours
    lease: Option<Lease>,
    /// it is ours
    bound: bool,
    /// when it began, and when the next message is to be sent
    since: u64,
    next: u64,
    tries: u32,
}

impl Client {
    /// `id`: something random.
    pub fn new(mac: [u8; 6], id: u32) -> Client {
        Client { mac, id, lease: None, bound: false, since: 0, next: 0, tries: 0 }
    }

    /// The address, once we have it (and until it runs out).
    pub fn lease(&self) -> Option<Lease> {
        self.lease.filter(|_| self.bound)
    }

    /// The frame to send now, if any.
    pub fn poll(&mut self, now: u64) -> Option<Vec<u8>> {
        if now < self.next {
            return None;
        }
        if let Some(l) = self.lease.filter(|_| self.bound) {
            let age = now - self.since;
            if age >= l.seconds as u64 * 1000 {
                (self.lease, self.bound, self.tries) = (None, false, 0);
            } else {
                // renew it, from half its time on
                self.next = now + 30_000;
                return Some(self.message(3, l.ip, &[]));
            }
        }
        self.tries += 1;
        if self.lease.is_some() && self.tries > 4 {
            (self.lease, self.tries) = (None, 0); // the offer came to nothing
        }
        self.next = now + 1000 * self.tries.min(8) as u64;
        Some(match self.lease {
            None => self.message(1, 0, &[]),
            Some(l) => {
                let (ip, server) = (l.ip.to_be_bytes(), l.server.to_be_bytes());
                let wanted = [&[50, 4][..], &ip, &[54, 4], &server].concat();
                self.message(3, 0, &wanted)
            }
        })
    }

    fn message(&self, kind: u8, ours: u32, options: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEAD + 300);
        out.extend_from_slice(&[255; 6]);
        out.extend_from_slice(&self.mac);
        out.extend_from_slice(&[8, 0, 0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0]);
        out.extend_from_slice(&ours.to_be_bytes());
        out.extend_from_slice(&[255; 4]);
        out.extend_from_slice(&[0, 68, 0, 67, 0, 0, 0, 0]);
        out.extend_from_slice(&[1, 1, 6, 0]);
        out.extend_from_slice(&self.id.to_be_bytes());
        // answer by broadcast, unless we have an address
        out.extend_from_slice(&[0, 0, if ours == 0 { 0x80 } else { 0 }, 0]);
        out.extend_from_slice(&ours.to_be_bytes());
        out.resize(HEAD + 28, 0);
        out.extend_from_slice(&self.mac);
        out.resize(HEAD + BOOTP, 0);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&[53, 1, kind]);
        out.extend_from_slice(options);
        out.extend_from_slice(&[12, 6]);
        out.extend_from_slice(b"tom-os");
        out.extend_from_slice(&[55, 4, 1, 3, 6, 51, 255]);
        out.resize(out.len().max(HEAD + 300), 0);
        finish(&mut out);
        out
    }

    /// Takes a frame that has come in; true if it was an answer to us.
    pub fn input(&mut self, frame: &[u8], now: u64) -> bool {
        let long_enough = frame.len() >= HEAD + BOOTP + 4;
        if !long_enough || frame[12..14] != [8, 0] || frame[14] != 0x45 || frame[23] != 17 || frame[36..38] != [0, 68] {
            return false;
        }
        let m = &frame[HEAD..];
        if m[0] != 2 || m[4..8] != self.id.to_be_bytes() || m[BOOTP..BOOTP + 4] != MAGIC {
            return false;
        }
        let options = &m[BOOTP + 4..];
        let word = |b: &[u8]| b.get(..4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let value = |code| option(options, code).and_then(word);
        let lease = Lease {
            ip: word(&m[16..]).unwrap_or(0),
            mask: value(1).unwrap_or(0xFFFF_FF00),
            router: value(3).unwrap_or(0),
            dns: value(6).unwrap_or(0),
            server: value(54).unwrap_or(0),
            seconds: value(51).unwrap_or(3600).max(60),
        };
        match option(options, 53).and_then(|o| o.first()) {
            Some(2) if self.lease.is_none() && lease.ip != 0 => {
                (self.lease, self.tries, self.next) = (Some(lease), 0, 0);
            }
            Some(5) if self.lease.is_some() && lease.ip != 0 => {
                (self.lease, self.bound, self.tries) = (Some(lease), true, 0);
                self.since = now;
                self.next = now + lease.seconds as u64 * 500;
            }
            Some(6) => {
                (self.lease, self.bound, self.tries) = (None, false, 0);
                self.next = now + 1000;
            }
            _ => {}
        }
        true
    }
}

// (run by `make test-host`)
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_and_server() {
        let mut c = Client::new([2, 0, 0, 0, 0, 1], 77);
        let (server, ip) = (0x0A000201, 0x0A000207);
        let ask = c.poll(0).unwrap();
        assert!(is_request(&ask) && c.poll(10).is_none());
        let offer = answer(&ask, [4; 6], server, ip, 0xFFFFFF00).unwrap();
        let mut other = offer.clone();
        other[HEAD + 4] ^= 1; // somebody else's
        assert!(!c.input(&other, 5) && c.input(&offer, 5) && c.lease().is_none());
        let request = c.poll(20).unwrap();
        assert!(c.input(&answer(&request, [4; 6], server, ip, 0xFFFFFF00).unwrap(), 30));
        let l = c.lease().unwrap();
        assert_eq!((l.ip, l.mask, l.server, l.seconds), (ip, 0xFFFFFF00, server, 0x15180));
        // renewed at half time
        assert!(c.poll(0x15180 * 500).is_none());
        let renew = c.poll(0x15180 * 500 + 31).unwrap();
        assert_eq!(renew[26..30], ip.to_be_bytes());
        assert!(c.input(&answer(&renew, [4; 6], server, ip, 0xFFFFFF00).unwrap(), 50_000_000));
        // refused: starts again
        let no = answer(&request, [4; 6], server, ip + 1, 0xFFFFFF00).unwrap();
        assert!(c.input(&no, 50_000_100) && c.lease().is_none());
        for n in 0..offer.len() {
            c.input(&offer[..n], 0);
        }
        // a checksum that adds up
        let sum: u32 = ask[14..34].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as u32).sum();
        assert_eq!((sum >> 16) + (sum & 0xFFFF), 0xFFFF);
    }
}

// SPDX-License-Identifier: GPL-2.0-only
//! Finding a name's IPv4 address (DNS, RFC 1035), by asking the network's
//! name server. Nothing here is trusted for more than where to connect:
//! TLS then checks that it is the right server.

use alloc::vec::Vec;
#[cfg(not(test))]
use {crate::net, crate::rt::KCell, alloc::format, alloc::string::String};

// (the parts that need the network are left out of the host tests)

/// The last answer: name, address, and until when (ms) it may be used.
#[cfg(not(test))]
static CACHE: KCell<Option<(String, u32, u64)>> = KCell::new(None);

/// A question for the A record of `name`.
fn question(id: u16, name: &str) -> Option<Vec<u8>> {
    let mut q = Vec::with_capacity(32 + name.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]); // recursion desired, one question
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]); // type A, class IN
    Some(q)
}

/// Skips a name (labels, or a pointer to them) at `at`.
fn skip_name(p: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *p.get(at)? as usize;
        match len {
            0 => return Some(at + 1),
            l if l & 0xC0 == 0xC0 => return Some(at + 2),
            l if l < 64 => at += 1 + l,
            _ => return None,
        }
    }
}

/// The first address in an answer to question `id`, and for how many
/// seconds it holds.
fn answer(p: &[u8], id: u16) -> Option<(u32, u32)> {
    if p.len() < 12 || p[..2] != id.to_be_bytes() || p[2] & 0x80 == 0 || p[3] & 0x0F != 0 {
        return None;
    }
    let questions = u16::from_be_bytes([p[4], p[5]]);
    let answers = u16::from_be_bytes([p[6], p[7]]);
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(p, at)? + 4;
    }
    for _ in 0..answers {
        at = skip_name(p, at)?;
        let head = p.get(at..at + 10)?;
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let class = u16::from_be_bytes([head[2], head[3]]);
        let ttl = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
        let len = u16::from_be_bytes([head[8], head[9]]) as usize;
        let data = p.get(at + 10..at + 10 + len)?;
        if kind == 1 && class == 1 && len == 4 {
            return Some((u32::from_be_bytes([data[0], data[1], data[2], data[3]]), ttl));
        }
        at += 10 + len;
    }
    None
}

#[cfg(not(test))]
struct Port;

#[cfg(not(test))]
impl Drop for Port {
    fn drop(&mut self) {
        net::udp_close();
    }
}

/// The address of `name` (a dotted IPv4 address is taken as it is).
#[cfg(not(test))]
pub fn resolve(name: &str) -> Result<u32, String> {
    if let Some(ip) = net::parse_ip(name) {
        return Ok(ip);
    }
    let now = net::now();
    if let Some((_, ip, _)) = CACHE.with(|c| c.clone()).filter(|(n, _, until)| n == name && now < *until) {
        return Ok(ip);
    }
    let servers = net::name_servers();
    if servers.is_empty() {
        return Err(String::from("no name server known (no network?)"));
    }
    let random = crate::random::u64();
    let port = 49152 + (random % 16000) as u16;
    if !net::udp_open(port) {
        return Err(String::from("the network is busy (/send or /receive is running)"));
    }
    let _port = Port;
    for (i, &server) in servers.iter().chain(servers.iter()).enumerate() {
        let id = (random >> 16) as u16 ^ i as u16;
        let q = question(id, name).ok_or_else(|| format!("not a name: {name}"))?;
        net::udp_peer(server);
        let _ = net::resolve(server); // the hardware address of the next hop
        net::udp_send(server, 53, &q);
        let until = net::now() + 1500;
        while net::now() < until {
            if crate::console::break_pending() {
                return Err(String::from("interrupted"));
            }
            match net::udp_take() {
                Some((from, 53, reply)) if from == server => {
                    if let Some((ip, ttl)) = answer(&reply, id) {
                        let keep = (ttl.clamp(30, 3600) as u64) * 1000;
                        CACHE.with(|c| *c = Some((String::from(name), ip, net::now() + keep)));
                        return Ok(ip);
                    }
                }
                Some(_) => {}
                None => net::idle(),
            }
        }
    }
    Err(format!("could not find the address of {name} (name servers: {})", servers.iter().map(|&s| net::fmt_ip(s)).collect::<Vec<_>>().join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_and_answers() {
        let q = question(0x1234, "api.anthropic.com").unwrap();
        assert_eq!(&q[..4], &[0x12, 0x34, 1, 0]);
        assert_eq!(&q[12..17], b"\x03api\x09");
        assert!(question(1, "a..b").is_none());
        // an answer as a resolver gives it: a CNAME (by a pointer), then the A record
        let mut a = q.clone();
        a[2] = 0x81;
        a[3] = 0x80;
        a[7] = 2;
        a.extend_from_slice(&[0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 4, 1, b'x', 0xC0, 16]);
        a.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 1, 44, 0, 4, 160, 79, 104, 10]);
        assert_eq!(answer(&a, 0x1234), Some((0xA04F_680A, 300)));
        assert_eq!(answer(&a, 0x1235), None);
        assert_eq!(answer(&a[..a.len() - 1], 0x1234), None);
        let mut refused = a.clone();
        refused[3] = 0x83; // NXDOMAIN
        assert_eq!(answer(&refused, 0x1234), None);
    }
}

//! Hands the computer at the other end of a USB cable its address: just
//! enough of a DHCP server for one client. It names no router and no name
//! server, so the computer keeps using its other networks for everything
//! else.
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
    let ip_len = (out.len() - 14) as u16;
    out[16..18].copy_from_slice(&ip_len.to_be_bytes());
    out[38..40].copy_from_slice(&(ip_len - 20).to_be_bytes());
    let sum: u32 = out[14..34].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as u32).sum();
    let sum = (sum & 0xFFFF) + (sum >> 16);
    let sum = !((sum & 0xFFFF) + (sum >> 16)) as u16;
    out[24..26].copy_from_slice(&sum.to_be_bytes());
    Some(out)
}

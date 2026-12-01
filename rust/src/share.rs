// SPDX-License-Identifier: GPL-2.0-only
//! Passing an app to somebody on the same network: /send and /receive. The
//! port is open only while one of the two runs.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::pass::{self, Incoming, Message, Offer, PIECE, PORT};
use crate::rt::plain_line;
use crate::sha256::sha256;
use crate::{console, cpu, fs, kprint, net, sched};

const SEND_FOR: u64 = 5 * 60_000;
const LOOK_FOR: u64 = 20_000;
/// after the first offer, how long to look for others
const MORE: u64 = 1500;
const OFFERS: usize = 8;
/// pieces asked for at once
const AT_ONCE: usize = 8;

/// The open port; closed on every way out.
struct Open;

impl Open {
    fn new() -> Result<Open, String> {
        if !net::up() {
            return Err(String::from("there is no local network here; pass the app on as a file instead (/pack)"));
        }
        if !net::udp_open(PORT) {
            return Err(String::from("apps are being passed on already"));
        }
        Ok(Open)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        net::udp_close();
    }
}

fn address(ip: u32) -> String {
    let [a, b, c, d] = ip.to_be_bytes();
    format!("{a}.{b}.{c}.{d}")
}

fn random() -> u64 {
    let mut n = cpu::entropy() ^ cpu::unix_time() as u64;
    n = (n ^ n >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    (n ^ n >> 27).wrapping_mul(0x94D0_49BB_1331_11EB)
}

/// Offers a packed app until Ctrl-C, or for five minutes.
pub fn send(path: &str, name: &[u8], author: &[u8]) -> Result<(), String> {
    let file = fs::read(path.as_bytes()).ok_or("not enough memory")?;
    let _open = Open::new()?;
    let offer = Offer { session: random(), size: file.len(), digest: sha256(&file), name: name.to_vec(), author: author.to_vec() };
    let ours: Vec<String> = net::cards().into_iter().filter(|c| c.2 != 0).map(|c| address(c.2)).collect();
    kprint!(
        "{} is offered to everybody on this network, for five minutes (Ctrl-C ends it).\n\
         It is not encrypted. Only the program is sent, not what the app has kept.\n\
         Your friend types /receive there (or /receive {}).\n\
         code: {}\n\
         Your friend must see the same code before adding it.\n",
        plain_line(name),
        ours.join(" or "),
        pass::code(&offer.digest)
    );
    let end = cpu::time_ms() + SEND_FOR;
    let last = (file.len() - 1) / PIECE * PIECE;
    let mut given: Vec<u32> = Vec::new();
    while cpu::time_ms() < end {
        while let Some((from, port, data)) = net::udp_take() {
            let answer = match Message::decode(&data) {
                Some(Message::Ask(n)) => Message::Offer(n, offer.clone()),
                Some(Message::Get(session, at)) if session == offer.session && at < file.len() => {
                    if at == last && !given.contains(&from) && given.len() < 100 {
                        given.push(from);
                        kprint!("{} has fetched it\n", address(from));
                    }
                    Message::Piece(session, at, file[at..(at + PIECE).min(file.len())].to_vec())
                }
                _ => continue,
            };
            net::udp_send(from, port, &answer.encode());
        }
        if console::break_pending() {
            break;
        }
        sched::idle();
    }
    kprint!("no longer offered\n");
    Ok(())
}

/// Looks for offers (from `only`, if given).
fn look(only: Option<u32>) -> Result<Vec<(u32, Offer)>, String> {
    let number = random();
    let ask = Message::Ask(number).encode();
    let start = cpu::time_ms();
    let (mut end, mut next) = (start + LOOK_FOR, start);
    let mut found: Vec<(u32, Offer)> = Vec::new();
    while cpu::time_ms() < end {
        if cpu::time_ms() >= next {
            next = cpu::time_ms() + 400;
            net::udp_send(only.unwrap_or(u32::MAX), PORT, &ask);
        }
        while let Some((from, port, data)) = net::udp_take() {
            let Some(Message::Offer(n, offer)) = Message::decode(&data) else { continue };
            let new = n == number && port == PORT && only.is_none_or(|ip| ip == from) && !found.iter().any(|f| f.0 == from && f.1.session == offer.session);
            if new && found.len() < OFFERS {
                found.push((from, offer));
                end = end.min(cpu::time_ms() + MORE);
            }
        }
        if console::break_pending() {
            return Err(String::from("interrupted"));
        }
        sched::idle();
    }
    Ok(found)
}

fn choose(found: Vec<(u32, Offer)>) -> Result<(u32, Offer), String> {
    let only = found.len() == 1;
    for (i, (ip, o)) in found.iter().enumerate() {
        kprint!("  {}  {} from {} ({} bytes)  code: {}\n", i + 1, plain_line(&o.name), address(*ip), o.size, pass::code(&o.digest));
    }
    let i = if only {
        0
    } else {
        console::forget_typed();
        kprint!("which one? ");
        let answer = console::readline(4, false).unwrap_or_default();
        let n: usize = core::str::from_utf8(&answer).ok().and_then(|a| a.trim().parse().ok()).unwrap_or(0);
        n.checked_sub(1).ok_or("none was chosen")?
    };
    found.into_iter().nth(i).ok_or(String::from("none was chosen"))
}

fn fetch(from: u32, offer: &Offer) -> Result<Vec<u8>, String> {
    if !fs::room(2 * offer.size) {
        return Err(String::from("not enough memory"));
    }
    let mut file = Incoming::new(offer.size).ok_or("not enough memory")?;
    let start = cpu::time_ms();
    let mut progress = start;
    loop {
        let wanted = file.missing(AT_ONCE);
        if wanted.is_empty() {
            break;
        }
        for &at in &wanted {
            net::udp_send(from, PORT, &Message::Get(offer.session, at).encode());
        }
        let mut left = wanted.len();
        let round = cpu::time_ms();
        while left > 0 && cpu::time_ms() - round < 250 {
            while let Some((ip, port, data)) = net::udp_take() {
                if let Some(Message::Piece(session, at, piece)) = Message::decode(&data)
                    && (ip, port, session) == (from, PORT, offer.session)
                    && wanted.contains(&at)
                    && file.add(at, &piece)
                {
                    left = left.saturating_sub(1);
                    progress = cpu::time_ms();
                }
            }
            if console::break_pending() {
                return Err(String::from("interrupted"));
            }
            sched::idle();
        }
        let now = cpu::time_ms();
        if now - progress > 8000 || now - start > 120_000 {
            return Err(String::from("the sender does not answer any more"));
        }
    }
    let file = file.done().ok_or("something is missing")?;
    if sha256(&file) != offer.digest {
        return Err(String::from("what came is not what was offered"));
    }
    Ok(file)
}

/// Finds and fetches what somebody offers: the file, and its code. Nothing
/// is added by this.
pub fn receive(address_given: &str) -> Result<(Vec<u8>, String), String> {
    let only = match address_given {
        "" => None,
        a => Some(net::parse_ip(a).ok_or("usage: /receive [address shown on the sender's screen]")?),
    };
    let _open = Open::new()?;
    kprint!("looking for an app that is offered on this network...\n");
    let found = look(only)?;
    if found.is_empty() {
        return Err(String::from("nothing was found (some networks keep devices apart; pass the app on as a file then, with /pack)"));
    }
    let (from, offer) = choose(found)?;
    let file = fetch(from, &offer)?;
    Ok((file, pass::code(&offer.digest)))
}

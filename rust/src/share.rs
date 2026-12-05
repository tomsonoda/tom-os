// SPDX-License-Identifier: GPL-2.0-only
//! Passing an app to somebody on the same network: /send and /receive. The
//! port is open only while one of the two runs.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::pass::{self, Agreed, Asking, Incoming, Message, Offer, PIECE, PORT};
use crate::rt::plain_line;
use crate::sha256::sha256;
use crate::{console, cpu, fs, kprint, net, random, sched};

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

/// Somebody who asked, and what was agreed with them.
struct Asker {
    /// where the ask came from: the same ask may come over more than one network (a cable and Wi-Fi)
    from: Vec<u32>,
    n: u64,
    key: Vec<u8>,
    session: u64,
    agreed: Agreed,
    answer: Vec<u8>,
    fetched: bool,
}

const ASKERS: usize = 32;
/// new askers a second, at most (each costs a key agreement)
const NEW_PER_SECOND: usize = 10;

fn secret<const N: usize>() -> Result<[u8; N], String> {
    random::secret().ok_or_else(|| String::from("this machine has no source of random numbers for keys (see /info); pass the app on as a file instead"))
}

/// Offers a packed app until Ctrl-C, or for five minutes.
pub fn send(path: &str, name: &[u8], author: &[u8]) -> Result<(), String> {
    let file = fs::read(path.as_bytes()).ok_or("not enough memory")?;
    let ours_secret = secret::<32>()?;
    let _open = Open::new()?;
    let offer = Offer { size: file.len(), digest: sha256(&file), name: name.to_vec(), author: author.to_vec() };
    let addresses: Vec<String> = net::cards().into_iter().filter(|c| c.2 != 0).map(|c| address(c.2)).collect();
    kprint!(
        "{} is offered to everybody on this network, for five minutes (Ctrl-C, or the stop key of the on-screen keyboard, ends it).\n\
         It is encrypted for each one who asks. Only the program is sent, not what the app has kept.\n\
         Your friend types /receive there (or /receive {}).\n\
         For each one who asks, a code is shown here: your friend must see the same one before adding it.\n",
        plain_line(name),
        addresses.join(" or "),
    );
    let end = cpu::time_ms() + SEND_FOR;
    let last = (file.len() - 1) / PIECE * PIECE;
    let mut askers: Vec<Asker> = Vec::new();
    let (mut second, mut new_in_second) = (0, 0);
    while cpu::time_ms() < end {
        while let Some((from, port, data)) = net::udp_take() {
            let answer = match Message::decode(&data) {
                Some(Message::Ask(n, key)) => {
                    if let Some(a) = askers.iter_mut().find(|a| a.n == n && a.key == key) {
                        if !a.from.contains(&from) && a.from.len() < 4 {
                            a.from.push(from);
                        }
                        a.answer.clone()
                    } else {
                        if cpu::time_ms() / 1000 != second {
                            (second, new_in_second) = (cpu::time_ms() / 1000, 0);
                        }
                        new_in_second += 1;
                        if new_in_second > NEW_PER_SECOND {
                            continue;
                        }
                        let session = random::u64();
                        let Ok(fresh) = secret::<32>() else { continue };
                        let Some((ours, agreed)) = pass::answer(&key, n, session, &ours_secret, &fresh) else { continue };
                        let answer = Message::Offer(n, session, ours, agreed.seal_offer(&offer)).encode();
                        kprint!("{} asks for it; code: {}\n", address(from), agreed.code(&offer.digest));
                        if askers.len() == ASKERS {
                            askers.remove(0);
                        }
                        askers.push(Asker { from: vec![from], n, key, session, agreed, answer: answer.clone(), fetched: false });
                        answer
                    }
                }
                Some(Message::Get(session, at)) if at < file.len() => {
                    let Some(a) = askers.iter_mut().find(|a| a.session == session && a.from.contains(&from)) else { continue };
                    if at == last && !a.fetched {
                        a.fetched = true;
                        kprint!("{} has fetched it\n", address(from));
                    }
                    Message::Piece(session, at, a.agreed.seal_piece(at, &file[at..(at + PIECE).min(file.len())])).encode()
                }
                _ => continue,
            };
            net::udp_send(from, port, &answer);
        }
        if console::break_pending() {
            break;
        }
        sched::idle();
    }
    kprint!("no longer offered\n");
    Ok(())
}

/// An offer that was found, opened with what was agreed with its sender.
struct Found {
    from: u32,
    /// the sender's X25519 key: the same for everything one /send offers
    key: [u8; 32],
    session: u64,
    agreed: Agreed,
    offer: Offer,
}

/// Looks for offers (from `only`, if given).
fn look(only: Option<u32>) -> Result<Vec<Found>, String> {
    let asking = Asking::new(&secret::<96>()?);
    let number = random::u64();
    let ask = Message::Ask(number, asking.key.clone()).encode();
    let start = cpu::time_ms();
    let (mut end, mut next) = (start + LOOK_FOR, start);
    let mut found: Vec<Found> = Vec::new();
    let mut tried = 0;
    while cpu::time_ms() < end {
        if cpu::time_ms() >= next {
            next = cpu::time_ms() + 400;
            net::udp_send(only.unwrap_or(u32::MAX), PORT, &ask);
        }
        while let Some((from, port, data)) = net::udp_take() {
            let Some(Message::Offer(n, session, offer_key, sealed)) = Message::decode(&data) else { continue };
            let key: [u8; 32] = offer_key[offer_key.len() - 32..].try_into().unwrap();
            let new = n == number && port == PORT && only.is_none_or(|ip| ip == from) && !found.iter().any(|f| (f.from, f.session) == (from, session) || f.key == key);
            // (each costs a key agreement)
            if !new || found.len() >= OFFERS || tried >= 4 * OFFERS {
                continue;
            }
            tried += 1;
            let Some(agreed) = asking.agree(number, session, &offer_key) else { continue };
            if let Some(offer) = agreed.open_offer(&sealed) {
                found.push(Found { from, key, session, agreed, offer });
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

fn choose(found: Vec<Found>) -> Result<Found, String> {
    let only = found.len() == 1;
    for (i, f) in found.iter().enumerate() {
        let o = &f.offer;
        kprint!("  {}  {} from {} ({} bytes)  code: {}\n", i + 1, plain_line(&o.name), address(f.from), o.size, f.agreed.code(&o.digest));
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

fn fetch(f: &Found) -> Result<Vec<u8>, String> {
    let offer = &f.offer;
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
            net::udp_send(f.from, PORT, &Message::Get(f.session, at).encode());
        }
        let mut left = wanted.len();
        let round = cpu::time_ms();
        while left > 0 && cpu::time_ms() - round < 250 {
            while let Some((ip, port, data)) = net::udp_take() {
                if let Some(Message::Piece(session, at, sealed)) = Message::decode(&data)
                    && (ip, port, session) == (f.from, PORT, f.session)
                    && wanted.contains(&at)
                    && let Some(piece) = f.agreed.open_piece(at, &sealed)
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
    let chosen = choose(found)?;
    let file = fetch(&chosen)?;
    Ok((file, chosen.agreed.code(&chosen.offer.digest)))
}

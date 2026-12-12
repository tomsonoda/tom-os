// SPDX-License-Identifier: GPL-2.0-only
//! A key for an LLM service (a long text nobody wants to type on a screen):
//! given to this machine by a computer it is connected to, with
//! tools/give_key.py there. The key is kept with the settings, which
//! neither apps nor the LLM can read, and is never shown.
//!
//! All are UDP datagrams to or from PORT, which is open only while /apikey
//! waits. Each starts with MAGIC and one byte:
//!
//!   1  computer: its new X25519 public key (32 bytes)
//!   2  this machine: its new X25519 public key (32 bytes)
//!   3  computer: the key, sealed (cipher.rs) with keys made from both
//!   4  this machine: kept        5: refused (not a key)
//!
//! Somebody in between could make keys with each side. What shows that is
//! the code that both screens show, which follows from both public keys: the
//! computer sends the key only after its user has said that the codes are
//! the same.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use alloc::string::String;
use alloc::vec::Vec;

use crate::cipher::Keys;
use crate::curve25519::{x25519, x25519_public};
use crate::rt::plain_line;
use crate::sha256::sha256;
use crate::{console, cpu, kprint, net, pass, random, sched, store};

pub const PORT: u16 = 7844;
const MAGIC: &[u8; 8] = b"TOMKEY01";
const SETTING: &str = "api-key";
const WAIT_FOR: u64 = 5 * 60_000;
const LONGEST: usize = 512;

/// The key that is kept, if there is one.
pub fn kept() -> Option<Vec<u8>> {
    store::setting(SETTING)
}

/// What a message says, if it is one of ours: its kind and the rest.
fn parse(data: &[u8]) -> Option<(u8, &[u8])> {
    let rest = data.strip_prefix(&MAGIC[..])?;
    Some((*rest.first()?, &rest[1..]))
}

fn message(kind: u8, rest: &[u8]) -> Vec<u8> {
    [&MAGIC[..], &[kind], rest].concat()
}

/// What both sides agree on from the two public keys: the keys that seal,
/// and the code that both screens show.
pub fn agree(shared: &[u8; 32], theirs: &[u8; 32], ours: &[u8; 32]) -> (Keys, String) {
    let transcript = sha256(&[&b"tom-os api key\0"[..], theirs, ours].concat());
    let code = pass::code(&sha256(&[&b"tom-os api key code\0"[..], &transcript].concat()));
    (Keys::new(shared, &transcript, b"api key"), code)
}

/// A key is one line of visible ASCII, not too short to be one.
pub fn acceptable(key: &[u8]) -> bool {
    (16..=LONGEST).contains(&key.len()) && key.iter().all(|&c| (0x21..0x7F).contains(&c))
}

/// The last four characters: enough to tell keys apart.
fn end_of(key: &[u8]) -> String {
    plain_line(&key[key.len().saturating_sub(4)..])
}

fn status() {
    match kept() {
        Some(key) => kprint!("a key is kept; it ends in ...{}  (/apikey new replaces it, /apikey forget removes it)\n", end_of(&key)),
        None => kprint!("no key is kept  (/apikey new takes one from a computer)\n"),
    }
}

/// Keeps a key typed with /set key; false if it is not one.
pub fn keep(key: &[u8]) -> bool {
    if !acceptable(key) {
        return false;
    }
    store::set(SETTING, Some(key));
    store::flush();
    true
}

/// Removes the kept key (/apikey forget, /set key off).
pub fn forget() {
    if kept().is_none() {
        return kprint!("no key is kept\n");
    }
    match store::erase(SETTING) {
        Ok(()) => kprint!("the key is forgotten\n"),
        Err(e) => kprint!("the key is no longer used, but its old copy on the disk could not be overwritten: {e}\n"),
    }
}

/// Waits for a computer to give a key, until Ctrl-C or for five minutes.
fn receive() -> Result<(), String> {
    let secret: [u8; 32] = random::secret().ok_or("this machine has no source of random numbers for keys (see /info)")?;
    let ours = x25519_public(&secret);
    if !net::up() {
        return Err(String::from("there is no network here: connect this machine to the computer with a cable first"));
    }
    if !net::udp_open(PORT) {
        return Err(String::from("the network port is in use (apps are being passed on); try again after that"));
    }
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            net::udp_close();
        }
    }
    let _open = Open;
    let addresses: Vec<String> = net::cards().into_iter().filter(|c| c.2 != 0).map(|c| net::fmt_ip(c.2)).collect();
    kprint!(
        "Waiting for a key, for five minutes (Ctrl-C, or the stop key of the on-screen keyboard, ends it).\n\
         On the computer this machine is connected to, run:\n  python3 tools/give_key.py {}\n\
         A code will be shown here and there: go on there only if both are the same.\n",
        addresses.first().map_or("<address>", |a| a.as_str()),
    );
    let end = cpu::time_ms() + WAIT_FOR;
    // the one computer this run talks to: its public key, and what was agreed
    let mut with: Option<([u8; 32], Keys)> = None;
    while cpu::time_ms() < end {
        while let Some((from, port, data)) = net::udp_take() {
            match parse(&data) {
                Some((1, theirs)) => {
                    let Ok(theirs) = <[u8; 32]>::try_from(theirs) else { continue };
                    match &with {
                        None => {
                            let (keys, code) = agree(&x25519(&secret, &theirs), &theirs, &ours);
                            kprint!("{} wants to give a key; code: {code}\n", net::fmt_ip(from));
                            with = Some((theirs, keys));
                        }
                        // (asked again: the answer was lost)
                        Some((known, _)) if *known == theirs => {}
                        // somebody else: this run has its computer
                        Some(_) => continue,
                    }
                    net::udp_send(from, port, &message(2, &ours));
                }
                Some((3, sealed)) => {
                    let Some(key) = with.as_ref().and_then(|w| w.1.open(&[0; 12], b"", sealed)) else { continue };
                    if !acceptable(&key) {
                        net::udp_send(from, port, &message(5, b""));
                        return Err(String::from("what arrived is not a key (one line of letters, digits and signs, 16 to 512 long)"));
                    }
                    store::set(SETTING, Some(&key));
                    let saved = store::flush();
                    net::udp_send(from, port, &message(4, b""));
                    kprint!("the key is kept; it ends in ...{}\n", end_of(&key));
                    if !store::kept() {
                        kprint!("Nothing is kept on this machine: after a restart the key is gone.\n");
                    } else if !saved {
                        kprint!("It could not be written to the disk yet (see /info).\n");
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        if console::break_pending() {
            return Err(String::from("stopped; no key was taken"));
        }
        sched::idle();
    }
    Err(String::from("no key arrived in five minutes"))
}

/// The /apikey command.
pub fn command(arg: &str) {
    match arg.trim() {
        "" => status(),
        "new" => {
            if let Err(e) = receive() {
                kprint!("{e}\n");
            }
        }
        "forget" => forget(),
        _ => kprint!("usage: /apikey | /apikey new | /apikey forget\n"),
    }
}

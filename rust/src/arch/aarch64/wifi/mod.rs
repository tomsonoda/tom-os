// SPDX-License-Identifier: GPL-2.0-only
//! Wi-Fi on the Nothing Phone (3a): a Qualcomm WCN6750-like radio whose
//! firmware runs on a processor of its own.
//!
//! `spmi` switches its clock and supply on, `wpss` starts the firmware,
//! `radio` moves messages and frames, `station` joins a network. Here: the
//! `/wifi` command, and the network card it makes.

pub(super) mod firmware;
mod radio;
mod spmi;
mod station;
pub(super) mod wpss;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use super::qcom;
use crate::console;
use crate::rt::{KCell, lossy};
use crate::{cpu, kprint, net, sched, store, wpa};
use station::{Safety, Station};

/// The station, unless somebody is working with it (see `Claim`).
static STATION: KCell<Option<Station>> = KCell::new(None);
/// the setting that keeps its key and name
const SETTING: &str = "wifi";
static BUSY: AtomicBool = AtomicBool::new(false);
static REJOINING: AtomicBool = AtomicBool::new(false);
/// The network whose key we know (name, key): the one to join again.
static KNOWN: KCell<Option<(Vec<u8>, [u8; 32])>> = KCell::new(None);
/// What has happened, for a debugger.
static LOG: KCell<String> = KCell::new(String::new());

/// Words, as the hardware has them.
fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Waits a little; the rest of the system goes on.
fn pause() {
    net::poll();
    sched::idle();
}

fn note(text: &str) {
    LOG.with(|l| {
        l.push_str(&format!("{} {text}\n", cpu::time_ms()));
        while l.len() > 1300 {
            let line = l.find('\n').map_or(l.len(), |i| i + 1);
            l.drain(..line);
        }
    });
}

/// For the debugger: the notes.
pub fn log() -> String {
    LOG.with(|l| l.clone())
}

/// For the debugger: the key of a network.
pub fn know(name: &[u8], key: [u8; 32]) {
    KNOWN.with(|k| *k = Some((name.to_vec(), key)));
}

/// The station, taken out so that nobody else works with it meanwhile.
struct Claim(Option<Station>);

impl Claim {
    fn take() -> Option<Claim> {
        (!BUSY.swap(true, Ordering::Relaxed)).then(|| Claim(STATION.with(Option::take)))
    }

    /// Where the radio may read and write: the region it may use, and the
    /// part of it that is ours. None on other machines (nothing there must
    /// be touched then).
    fn places() -> Option<(usize, usize, usize)> {
        let scratch = qcom::low_memory(0x8_0000, 0x10_0000)?;
        let region = qcom::low_memory(0, 0x20_0000)?;
        Some((scratch, region, qcom::low_memory(0x20_0000, radio::MEMORY)?))
    }

    /// The radio, started anew or as it is.
    fn station(&mut self, anew: bool) -> Result<&mut Station, String> {
        if anew || wpss::crash().is_some() {
            self.0 = None;
        }
        if self.0.is_none() {
            let (scratch, region, memory) = Self::places().ok_or("no memory for the radio")?;
            let started = Station::start(scratch, (region, 0x200_0000), memory);
            self.0 = Some(started?);
        }
        self.0.as_mut().ok_or_else(|| String::from("no radio"))
    }

    /// Joins the network `name`.
    fn join(&mut self, name: &[u8], key: [u8; 32], anew: bool) -> Result<(), String> {
        let anew = anew || self.0.as_ref().is_some_and(|s| s.link.is_some() || s.used);
        let station = self.station(anew)?;
        if anew || station.choose(name).is_none() {
            note("listening");
            station.scan()?;
        }
        let network = station.choose(name).cloned().ok_or("no such network")?;
        match network.safety {
            Safety::Wpa2 => station.join(&network, key),
            Safety::Open => Err(String::from("it has no password: tom-os does not use such networks")),
            Safety::Other => Err(String::from("it does not take WPA2, the only kind tom-os knows")),
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        STATION.with(|s| *s = self.0.take());
        BUSY.store(false, Ordering::Relaxed);
    }
}

// ------------------------------------------------------------ the command

/// `/wifi`: what there is; `/wifi <name>`: joins it.
pub fn command(name: &str) {
    if Claim::places().is_none() {
        kprint!("this machine has no Wi-Fi that tom-os can use\n");
    } else if !firmware::present() {
        kprint!("this kernel was built without the radio's firmware (make phone FIRMWARE=...)\n");
    } else if let Err(why) = act(name) {
        note(&why);
        kprint!("Wi-Fi: {why}\n");
    }
}

fn act(name: &str) -> Result<(), String> {
    let mut claim = Claim::take().ok_or("busy, try again in a moment")?;
    if name == "forget" {
        drop(claim);
        return forget();
    }
    if name.is_empty() {
        kprint!("listening ...\n");
        let station = claim.station(false)?;
        station.scan()?;
        let mut shown: Vec<&[u8]> = Vec::new();
        let joined = station.link.as_ref().map(|l| l.network.name.as_slice());
        for n in &station.networks {
            if shown.contains(&n.name.as_slice()) {
                continue;
            }
            shown.push(&n.name);
            let band = if n.frequency > 3000 { "5 GHz" } else { "2.4 GHz" };
            let what = match n.safety {
                Safety::Wpa2 => "",
                Safety::Open => ", no password",
                Safety::Other => ", cannot be used",
            };
            let mark = if joined == Some(n.name.as_slice()) { "* " } else { "  " };
            kprint!("{mark}{:<26} {band}, {}{what}\n", lossy(&n.name), strength(n.signal));
        }
        kprint!("join one with /wifi <name>\n");
        return Ok(());
    }
    let known = KNOWN.with(|k| k.clone()).filter(|k| k.0 == name.as_bytes());
    let key = match known {
        Some((_, key)) => key,
        None => {
            kprint!("password: ");
            let Some(password) = console::read_secret(64) else { return Ok(()) };
            if !(8..=63).contains(&password.len()) {
                return Err(String::from("a password has 8 to 63 characters"));
            }
            wpa::master_key(&password, name.as_bytes())
        }
    };
    kprint!("connecting ...\n");
    claim.join(name.as_bytes(), key, false)?;
    let lease = claim.0.as_ref().and_then(Station::lease);
    know(name.as_bytes(), key);
    store::set(SETTING, Some(&[&key[..], name.as_bytes()].concat()));
    drop(claim);
    net::add_card(Box::new(Card));
    keep_joined();
    let [a, b, c, d] = lease.map_or(0, |l| l.0).to_be_bytes();
    kprint!("connected; our address is {a}.{b}.{c}.{d}\n");
    Ok(())
}

/// Joins the network whose key is kept, in the background.
pub fn start() {
    let Some(kept) = store::setting(SETTING).filter(|k| k.len() > 32) else { return };
    if Claim::places().is_some() && firmware::present() {
        know(&kept[32..], core::array::from_fn(|i| kept[i]));
        keep_joined();
    }
}

/// Leaves the network and forgets its key.
fn forget() -> Result<(), String> {
    let mut claim = Claim::take().ok_or("busy, try again in a moment")?;
    KNOWN.with(|k| *k = None);
    let erased = store::erase(SETTING);
    net::remove_card(station::MAC);
    if claim.0.take().is_some() {
        wpss::stop();
    }
    erased.map_err(|why| format!("left, but the key could not be erased from the storage ({why})"))?;
    kprint!("forgotten\n");
    Ok(())
}

fn keep_joined() {
    if !REJOINING.swap(true, Ordering::Relaxed) {
        sched::spawn(Box::new(rejoin), sched::tty());
    }
}

fn strength(signal: u32) -> &'static str {
    match signal {
        35.. => "strong",
        20.. => "good",
        10.. => "weak",
        _ => "very weak",
    }
}

/// Joins the network again when the connection is lost (a thread).
fn rejoin() {
    let mut wait = 500;
    loop {
        sched::sleep_ms(wait);
        let lost = STATION.with(|s| s.as_ref().and_then(|s| s.link.as_ref()?.lost.clone()));
        // (none: an earlier try has failed)
        let gone = !BUSY.load(Ordering::Relaxed) && STATION.with(|s| s.as_ref().is_none_or(|s| s.link.is_none()));
        if lost.is_none() && !gone {
            wait = 2000;
            continue;
        }
        let Some((name, key)) = KNOWN.with(|k| k.clone()) else { continue };
        let Some(mut claim) = Claim::take() else { continue };
        if let Some(why) = lost {
            note(&why);
        }
        match claim.join(&name, key, true) {
            Ok(()) => {
                drop(claim);
                net::add_card(Box::new(Card));
            }
            Err(why) => {
                note(&why);
                wait = (wait * 2).min(60_000);
            }
        }
    }
}

// --------------------------------------------------------------- the card

struct Card;

impl net::Card for Card {
    fn describe(&self) -> String {
        STATION.with(|s| match s.as_ref().and_then(|s| Some((s, s.link.as_ref()?))) {
            Some((s, link)) => {
                let (received, sent, dropped) = s.radio.counts;
                let state = link.lost.as_deref().unwrap_or("connected");
                let name = lossy(&link.network.name);
                format!("Wi-Fi {name} ({state}; {received} in, {sent} out, {dropped} dropped)")
            }
            None => String::from("Wi-Fi (connecting)"),
        })
    }

    fn mac(&self) -> [u8; 6] {
        station::MAC
    }

    fn send(&mut self, frame: &[&[u8]]) {
        let frame = frame.concat();
        STATION.with(|s| s.iter_mut().for_each(|s| s.send(&frame)));
    }

    fn receive(&mut self, frame: &mut Vec<u8>) -> bool {
        match STATION.with(|s| s.as_mut().and_then(Station::receive)) {
            Some(f) => {
                *frame = f;
                true
            }
            None => false,
        }
    }

    fn receive_done(&mut self) {
        STATION.with(|s| s.iter_mut().for_each(Station::look_after));
    }

    fn lease(&self) -> Option<(u32, u32, u32)> {
        STATION.with(|s| s.as_ref().and_then(Station::lease))
    }

    fn dns(&self) -> Option<u32> {
        STATION.with(|s| s.as_ref().and_then(Station::dns))
    }
}

// SPDX-License-Identifier: GPL-2.0-only
//! `/mirror <ip>`: shows this screen, and where the finger is, on another
//! computer in the same network (tools/mirror_view.py there), for a
//! demonstration, and plays the sound of apps there (also on a machine
//! without a sound driver, such as the phone). Datagrams go from here to
//! that address only; nothing is taken from the network, so the other
//! computer cannot control this one.
//! They are not encrypted: whoever is on the same network can see them.

use alloc::boxed::Box;
use alloc::format;

use crate::rt::KCell;
use crate::{kprint, net, sched, sound, wm};

/// The viewer's port (and ours).
pub const PORT: u16 = 7850;
/// kilobytes a second, unless told otherwise
const RATE: u32 = 1500;
/// how often the screen is looked at
const EVERY_MS: u64 = 10;
/// all rows are sent again within about this time, changed or not
const ROUND_MS: u64 = 3000;

/// Where to (address, port), and how many kilobytes a second; None: off.
static TARGET: KCell<Option<(u32, u16, u32)>> = KCell::new(None);
static RUNNING: KCell<bool> = KCell::new(false);

/// Is the screen being mirrored?
pub fn on() -> bool {
    TARGET.with(|t| t.is_some())
}

pub fn command(arg: &str) {
    let arg = arg.trim();
    if arg.is_empty() {
        match TARGET.with(|t| *t) {
            Some((ip, port, rate)) => kprint!("showing this screen on {}:{port} ({rate} KB/s at most)\n", net::fmt_ip(ip)),
            None => kprint!("usage: /mirror <ip of the computer>[:port] [KB/s]  |  /mirror off\n"),
        }
        return;
    }
    if arg == "off" {
        TARGET.with(|t| *t = None);
        kprint!("mirroring stopped\n");
        return;
    }
    if !wm::active() {
        kprint!("mirroring needs graphical mode\n");
        return;
    }
    let mut words = arg.split_whitespace();
    let (host, port) = match words.next().unwrap_or("").split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|&p| p != 0)),
        None => (arg.split_whitespace().next().unwrap_or(""), Some(PORT)),
    };
    let rate = words.next().map_or(Some(RATE), |w| w.parse::<u32>().ok().filter(|&r| (50..=20000).contains(&r)));
    let (Some(ip), Some(port), Some(rate)) = (net::parse_ip(host), port, rate) else {
        kprint!("usage: /mirror <ip of the computer>[:port] [KB/s, 50..20000]  |  /mirror off\n");
        return;
    };
    if let Err(e) = net::resolve(ip) {
        kprint!("{} cannot be reached: {}\n", net::fmt_ip(ip), e.text());
        return;
    }
    TARGET.with(|t| *t = Some((ip, port, rate)));
    if !RUNNING.with(|r| core::mem::replace(r, true)) {
        wm::mirror(true);
        sound::tap(true);
        if sched::spawn(Box::new(pump), sched::tty()).is_none() {
            RUNNING.with(|r| *r = false);
            TARGET.with(|t| *t = None);
            wm::mirror(false);
            sound::tap(false);
            kprint!("cannot start mirroring: too many threads or too little memory\n");
            return;
        }
    }
    kprint!("{}", format!("showing this screen on {} (on that computer: python3 tools/mirror_view.py)\n", net::fmt_ip(ip)));
}

fn pump() {
    // rows of the slow round per look, so that a round takes ROUND_MS
    let rows = |height: i32| (height as u64 * EVERY_MS / ROUND_MS).max(1) as i32;
    while let Some((ip, port, rate)) = TARGET.with(|t| *t) {
        // sound first: late, it is of no use
        for (at, samples) in sound::tapped() {
            net::udp_send_from(PORT, ip, port, &sound_packet(at, &samples));
        }
        let budget = (rate as u64 * 1024 * EVERY_MS / 1000) as usize;
        for p in wm::mirror_packets(budget, rows(1200)) {
            net::udp_send_from(PORT, ip, port, &p);
        }
        sched::sleep_ms(EVERY_MS);
    }
    wm::mirror(false);
    sound::tap(false);
    RUNNING.with(|r| *r = false);
}

/// "TM", 3, 0; the number of the first sample (u32), the rate (u16), and
/// the samples (i16, mono), all little endian.
fn sound_packet(at: u32, samples: &[i16]) -> alloc::vec::Vec<u8> {
    let mut p = alloc::vec::Vec::with_capacity(10 + 2 * samples.len());
    p.extend_from_slice(b"TM\x03\x00");
    p.extend_from_slice(&at.to_le_bytes());
    p.extend_from_slice(&(sound::TAP_RATE as u16).to_le_bytes());
    for s in samples {
        p.extend_from_slice(&s.to_le_bytes());
    }
    p
}

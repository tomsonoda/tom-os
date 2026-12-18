// SPDX-License-Identifier: GPL-2.0-only
//! Sound on the Nothing Phone (3a): its speakers are behind an audio
//! processor with firmware of its own, and two amplifiers.
//!
//! `adsp` starts the processor and talks to it, `graph` has it carry sound
//! from memory to the wires, `amp` switches the amplifiers on. Here: the
//! thread that brings all of it up, the sound card it makes for sound.rs,
//! and the volume buttons.
//!
//! The firmware and the amplifiers' settings are the phone maker's and not
//! part of tom-os (see wifi/firmware.rs); without them nothing plays.

mod adsp;
mod amp;
mod graph;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use super::mmio::Registers;
use super::qcom;
use super::wifi::firmware;
use crate::rt::KCell;
use crate::{cpu, net, sched};
use graph::{Graph, PERIOD};

/// What has happened, for a debugger.
static LOG: KCell<String> = KCell::new(String::new());
/// 0: not started, 1: starting, 2: plays, 3: failed
static STATE: AtomicU8 = AtomicU8::new(0);
/// how loud (0 to LEVELS), and when it last changed (0: never)
static LEVEL: AtomicU8 = AtomicU8::new(10);
static CHANGED: AtomicU64 = AtomicU64::new(0);
static SPEAKERS: KCell<Option<Speakers>> = KCell::new(None);

/// how loud the amplifiers are set (0 to 15; the phone's own setting is 6,
/// used here; how loud it is, is set in what is played)
const GAIN: u16 = 6;
/// steps of loudness, 3 dB each
const LEVELS: usize = 15;
/// periods handed to the processor ahead: 80 ms
const AHEAD: usize = 4;
const FRAMES: usize = PERIOD / 4;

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

/// For the debugger: the notes, and how the amplifiers are.
pub fn log() -> String {
    let mut text = LOG.with(|l| l.clone());
    if STATE.load(Ordering::Relaxed) >= 2 {
        text.push_str(&amp::status());
        text.push('\n');
    }
    text
}

/// Is there what the speakers need (the firmware, the amplifiers' file)?
pub fn present() -> bool {
    firmware::file("adsp.mdt").is_some() && amp::present()
}

/// How loud the speakers are: the level, the highest level, and when it
/// last changed (0: never).
pub fn volume() -> (usize, usize, u64) {
    (LEVEL.load(Ordering::Relaxed) as usize, LEVELS, CHANGED.load(Ordering::Relaxed))
}

pub fn state() -> u8 {
    STATE.load(Ordering::Relaxed)
}

/// Brings the speakers up, in a thread of its own: it takes seconds.
pub fn start() {
    if present() && STATE.compare_exchange(0, 1, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        sched::spawn(Box::new(bring_up), sched::tty());
    }
}

fn bring_up() {
    let result = (|| {
        // memory the processor can reach: for its start, and for sound
        let scratch = qcom::low_memory(0x10_0000, 0x1_0000).ok_or("no memory for the audio processor")?;
        let buffer = qcom::low_memory(0x11_0000, 0x1_0000).ok_or("no memory for sound")?;
        let adsp = adsp::Adsp::start(scratch)?;
        amp::wires();
        qcom::flush(buffer, 0x1_0000);
        // SAFETY: memory of ours (see `low_memory`)
        let silence = unsafe { Registers::new(buffer) };
        (0..0x1_0000).step_by(4).for_each(|i| silence.write32(i, 0));
        let graph = Graph::start(adsp, buffer)?;
        note("graph started");
        // (the amplifiers want the wires' clocks, which run now)
        let amplifiers = amp::start(GAIN);
        for (i, a) in amplifiers.iter().enumerate() {
            note(&match a {
                Ok(()) => format!("amplifier {i} on"),
                Err(why) => why.clone(),
            });
        }
        if amplifiers.iter().all(Result::is_err) {
            return Err(String::from("no amplifier"));
        }
        Ok(graph)
    })();
    match result {
        Ok(mut graph) => {
            graph.adsp.hurry();
            SPEAKERS.with(|s| *s = Some(Speakers::new(graph)));
            STATE.store(2, Ordering::Relaxed);
        }
        Err(why) => {
            note(&why);
            STATE.store(3, Ordering::Relaxed);
        }
    }
}

// ------------------------------------------------------- the sound card

struct Speakers {
    graph: Graph,
    /// the next period to write, and how many the processor has not
    /// finished
    next: usize,
    ahead: usize,
    /// periods of silence written in a row; beyond a few, nothing is
    /// handed over until there is sound again
    quiet: usize,
    level: usize,
    keys: Keys,
    /// a short sound of our own when the loudness changes: frames left
    beep: usize,
}

/// Mixing by the clock while nothing plays (before the speakers are up,
/// too): the frames mixed so far.
static CLOCK: KCell<u64> = KCell::new(0);

impl Speakers {
    fn new(graph: Graph) -> Speakers {
        Speakers { graph, next: 0, ahead: 0, quiet: usize::MAX / 2, level: 10, keys: Keys::new(), beep: 0 }
    }

    /// Mixes a period into its place in the shared memory; false if it is
    /// silent.
    fn fill(&mut self, mix: &mut dyn FnMut(&mut [i16])) -> bool {
        let mut frames = [0i16; FRAMES];
        frames.chunks_mut(crate::sound::MOST).for_each(|c| mix(c));
        // 3 dB a step, in 1/256
        let scale = (0..LEVELS - self.level).fold(256i32, |s, _| s * 181 / 256);
        let scale = if self.level == 0 { 0 } else { scale };
        // SAFETY: memory of ours that the processor reads
        let out = unsafe { Registers::new(self.graph.period(self.next)) };
        let mut sound = false;
        for (i, &s) in frames.iter().enumerate() {
            let mut v = s as i32;
            if self.beep != 0 {
                // 1 kHz, soft at its ends
                let n = (self.beep % 48) as i32;
                let wave = if n < 24 { n * 2 - 24 } else { 72 - n * 2 } * 300;
                v += wave * (self.beep.min(480) as i32) / 480;
                self.beep -= 1;
            }
            let v = (v * scale >> 8).clamp(-32768, 32767) as u16 as u32;
            sound |= v != 0;
            out.write32(4 * i, v | v << 16); // left and right
        }
        sound
    }

    fn poll(&mut self, mix: &mut dyn FnMut(&mut [i16])) {
        self.ahead = self.ahead.saturating_sub(self.graph.played());
        battery_poll(&mut self.graph.adsp);
        if let Some(step) = self.keys.pressed() {
            self.level = self.level.saturating_add_signed(step).min(LEVELS);
            LEVEL.store(self.level as u8, Ordering::Relaxed);
            CHANGED.store(cpu::time_ms().max(1), Ordering::Relaxed);
            self.beep = 4800;
        }
        let now = cpu::time_ms() * 48;
        let due = CLOCK.with(|c| {
            // (after a pause, time goes on without us)
            *c = (*c).max(now.saturating_sub(4 * FRAMES as u64));
            *c
        });
        // while it plays, the processor says when; in silence, the clock
        let playing = self.quiet < 10;
        while self.ahead < AHEAD && (playing || due + (FRAMES as u64) <= now || self.beep != 0) {
            let sound = self.fill(mix);
            CLOCK.with(|c| *c += FRAMES as u64);
            self.quiet = if sound { 0 } else { self.quiet.saturating_add(1) };
            if self.quiet < 10 {
                if !self.graph.play(self.next) {
                    break;
                }
                self.next += 1;
                self.ahead += 1;
            }
            if self.quiet >= 10 {
                break; // silence: the clock says when to look again
            }
        }
        if playing && self.ahead >= AHEAD {
            CLOCK.with(|c| *c = (*c).max(now));
        }
    }
}

pub fn poll(mix: &mut dyn FnMut(&mut [i16])) {
    let played = SPEAKERS.try_with(|s| s.as_mut().map(|s| s.poll(mix)).is_some());
    if played != Some(true) {
        // not up (yet): time passes for what is played all the same
        let now = cpu::time_ms() * 48;
        CLOCK.with(|c| {
            *c = (*c).max(now.saturating_sub(4 * FRAMES as u64));
            let mut block = [0i16; 480];
            while *c + 480 <= now {
                mix(&mut block);
                *c += 480;
            }
        });
    }
}

// ------------------------------------------------------------ the battery

/// What the battery's manager said last: how full the battery is (in
/// hundredths of a percent), and whether it is charging; u32::MAX: not
/// known (yet).
static CHARGE: AtomicU32 = AtomicU32::new(u32::MAX);
static CHARGING: AtomicU8 = AtomicU8::new(0);
/// when it was asked last
static ASKED: AtomicU64 = AtomicU64::new(0);

/// the battery's manager's messages: from whom, a request (and its
/// answer), "get a property of the battery", and the properties
const BATTMGR: u32 = 32778;
const REQUEST: u32 = 1;
const PROPERTY_GET: u32 = 0x30;
const STATUS: u32 = 0;
const CAPACITY: u32 = 4;
/// the voltage (microvolts) and the current (microamperes, signed) now,
/// as Linux's qcom_battmgr numbers them
const VOLTAGE_NOW: u32 = 7;
const CURRENT_NOW: u32 = 9;
/// what STATUS says while it charges, and when it is full (as Linux's
/// POWER_SUPPLY_STATUS_*)
const STATUS_CHARGING: u32 = 1;
const STATUS_FULL: u32 = 4;

/// The battery's voltage (microvolts) as last said.
static VOLTAGE: AtomicU32 = AtomicU32::new(0);
/// What was drawn from the battery, in milliwatt-samples and samples:
/// while the screen was on, and while it slept.
static DRAWN: KCell<[(u64, u64); 2]> = KCell::new([(0, 0); 2]);

/// The power drawn from the battery on average while the screen was on,
/// and while it slept (milliwatts), and the number of measures of each;
/// None before the battery's manager has said.
pub fn battery_drawn() -> Option<[(u32, u64); 2]> {
    let d = DRAWN.try_with(|d| *d)?;
    (d[0].1 + d[1].1 > 0).then(|| d.map(|(sum, n)| ((sum / n.max(1)) as u32, n)))
}

/// How full the battery is (percent), and whether it is charging; None
/// until the battery's manager has said.
pub fn battery() -> Option<(u8, bool)> {
    let charge = CHARGE.load(Ordering::Relaxed);
    (charge != u32::MAX).then(|| (((charge + 50) / 100).min(100) as u8, CHARGING.load(Ordering::Relaxed) != 0))
}

/// Asks the battery's manager now and then (every 30 seconds; every 2
/// until it has answered), and takes its answers.
fn battery_poll(adsp: &mut adsp::Adsp) {
    if !adsp.open_channel(adsp::BATTERY) {
        return;
    }
    let now = cpu::time_ms();
    // (the current every 10 seconds: what the phone draws, with the
    // screen on and asleep, is measured so)
    let every = if CHARGE.load(Ordering::Relaxed) == u32::MAX { 2000 } else { 10_000 };
    if now >= ASKED.load(Ordering::Relaxed) + every {
        let asked = [CAPACITY, STATUS, VOLTAGE_NOW, CURRENT_NOW].iter().all(|&property| adsp.offer(adsp::BATTERY, &words(&[BATTMGR, REQUEST, PROPERTY_GET, 0, property, 0])));
        if asked {
            ASKED.store(now, Ordering::Relaxed);
        }
    }
    while let Some(m) = adsp.inbox(adsp::BATTERY).pop_front() {
        let word = |at: usize| m.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        // the header (from whom, of which kind, what), the property, its value, and an error
        if word(0) != Some(BATTMGR) || word(8) != Some(PROPERTY_GET) || word(20) != Some(0) {
            continue;
        }
        match (word(12), word(16)) {
            (Some(CAPACITY), Some(v)) if v <= 10_000 => CHARGE.store(v, Ordering::Relaxed),
            (Some(STATUS), Some(v)) => CHARGING.store((v == STATUS_CHARGING || v == STATUS_FULL) as u8, Ordering::Relaxed),
            (Some(VOLTAGE_NOW), Some(v)) => VOLTAGE.store(v, Ordering::Relaxed),
            // (drawn from the battery: not while it is charged)
            (Some(CURRENT_NOW), Some(v)) if CHARGING.load(Ordering::Relaxed) == 0 => {
                let (micro_a, micro_v) = ((v as i32).unsigned_abs() as u64, VOLTAGE.load(Ordering::Relaxed) as u64);
                let milliwatts = micro_a * micro_v / 1_000_000_000;
                if micro_v > 0 && milliwatts < 20_000 {
                    let asleep = crate::gfx::asleep() as usize;
                    DRAWN.with(|d| {
                        d[asleep].0 += milliwatts;
                        d[asleep].1 += 1;
                    });
                }
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------- the power button

/// The power button, newly pressed: the "KPDPWR" input of the PMK8550
/// (chip 0, register 0x1310, bit 7; volume down is bit 6 of the same).
/// Looked at every 30 ms.
pub fn power_pressed() -> bool {
    static POWER: KCell<Option<(Option<usize>, bool, u64)>> = KCell::new(None);
    POWER
        .try_with(|p| {
            let (channel, held, looked) = p.get_or_insert_with(|| (Keys::new().channels[0], true, 0));
            let now = cpu::time_ms();
            if now < *looked + 30 {
                return false;
            }
            *looked = now;
            let Some(v) = channel.and_then(|c| Keys::read(c, 0x10)) else { return false };
            let down = v & 0x80 != 0;
            // (held at the start: the press that switched the phone on)
            !core::mem::replace(held, down) && down
        })
        .unwrap_or(false)
}

// ----------------------------------------------------- the volume buttons

/// The two buttons, read from the power management chips over their bus
/// (SPMI), through its channels for reading: volume down is the "RESIN"
/// input of the PMK8550 (chip 0, register 0x1310, bit 6), volume up a pin
/// of the PMXR2230 (chip 1, register 0x8D08, bit 0, low when pressed).
struct Keys {
    channels: [Option<usize>; 2],
    held: [bool; 2],
    looked: u64,
}

const BUS_CORE: usize = 0xC40_0000;
const BUS_READERS: usize = 0xC44_0000;

impl Keys {
    fn new() -> Keys {
        // SAFETY: the bus controller's registers
        let core = unsafe { Registers::new(BUS_CORE) };
        let count = (core.read32(4) & 0x7FF) as usize;
        let channel = |chip: u32, block: u32| {
            (0..count).find(|&i| {
                let e = core.read32(0x2000 + 4 * i);
                e != 0 && e >> 8 & 0xFFF == (chip << 8 | block)
            })
        };
        Keys { channels: [channel(0, 0x13), channel(1, 0x8D)], held: [false; 2], looked: 0 }
    }

    fn read(channel: usize, register: u32) -> Option<u8> {
        // SAFETY: a reading channel of the bus controller's
        let c = unsafe { Registers::new(BUS_READERS + 0x20 * channel) };
        c.write32(0, 1 << 27 | register << 4); // read one byte
        let mut status = 0;
        for _ in 0..2000 {
            status = c.read32(8);
            if status != 0 {
                break;
            }
        }
        (status == 1).then(|| c.read32(0x18) as u8)
    }

    /// A button newly pressed: -1 (down) or 1 (up).
    fn pressed(&mut self) -> Option<isize> {
        let now = cpu::time_ms();
        if now < self.looked + 50 {
            return None;
        }
        self.looked = now;
        let down = self.channels[0].and_then(|c| Keys::read(c, 0x10)).is_some_and(|v| v & 0x40 != 0);
        let up = self.channels[1].and_then(|c| Keys::read(c, 0x08)).is_some_and(|v| v & 1 == 0);
        let before = core::mem::replace(&mut self.held, [down, up]);
        match (down && !before[0], up && !before[1]) {
            (true, _) => Some(-1),
            (_, true) => Some(1),
            _ => None,
        }
    }
}

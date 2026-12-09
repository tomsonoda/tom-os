// SPDX-License-Identifier: GPL-2.0-only
//! The two speaker amplifiers (NXP/Goodix TFA9873, at 0x34 and 0x35 on an
//! I2C bus): started the way the phone maker's driver does it, with the
//! settings from the phone's own file (tfa98xx.cnt), which is not part of
//! tom-os. Written with the TFA98xx driver's sources as the reference
//! (tfa_dsp.c, tfa_init.c, tfa_container.c; GPL-2.0).
//!
//! The bus is driven by hand on its two pins: the chip's own I2C engine
//! for them would need its clocks and a driver, and this is used once.

use alloc::format;
use alloc::string::String;

use super::super::mmio::Registers;
use super::super::wifi::firmware;
use crate::cpu;

const PINS: usize = 0xF10_0000;
const DATA: usize = 59;
const CLOCK: usize = 60;
/// the wires to the amplifiers: bit clock, data in, data out, word clock
const SOUND_PINS: [usize; 4] = [15, 16, 17, 18];

fn pin(n: usize) -> Registers {
    // SAFETY: the pin controller's registers for pin `n`
    unsafe { Registers::new(PINS + 0x1000 * n) }
}

/// What a pin is for (0: a plain pin), its pull (0 none, 3 up) and
/// strength.
fn set_up(n: usize, function: u32, pull: u32, milliamps: u32) {
    let p = pin(n);
    let mut v = p.read32(0) & !(3 | 15 << 2 | 7 << 6 | 1 << 9);
    v |= pull | function << 2 | (milliamps / 2 - 1) << 6;
    if v >> 11 & 1 != 0 {
        v |= 1 << 12; // ours, not the low-power island's
    }
    p.write32(0, v);
}

/// The wires carry sound (function 2 of their pins).
pub fn wires() {
    SOUND_PINS.into_iter().for_each(|n| set_up(n, 2, 0, 8));
}

/// The bus: a line is low when its pin drives 0, and high when the pin
/// only listens and the pull-up has it.
struct Bus {
    before: [u32; 2],
}

fn quarter() {
    let end = cpu::time_us() + 3;
    while cpu::time_us() < end {
        core::hint::spin_loop();
    }
}

impl Bus {
    fn new() -> Bus {
        let before = [pin(DATA).read32(0), pin(CLOCK).read32(0)];
        for n in [DATA, CLOCK] {
            pin(n).write32(4, 0);
            set_up(n, 0, 3, 2);
        }
        Bus { before }
    }

    fn line(&self, n: usize, high: bool) {
        let v = pin(n).read32(0);
        pin(n).write32(0, if high { v & !(1 << 9) } else { v | 1 << 9 });
        quarter();
    }

    fn start(&self) {
        self.line(DATA, true);
        self.line(CLOCK, true);
        self.line(DATA, false);
        self.line(CLOCK, false);
    }

    fn stop(&self) {
        self.line(DATA, false);
        self.line(CLOCK, true);
        self.line(DATA, true);
    }

    /// Sends a byte; true if it was taken.
    fn byte(&self, b: u8) -> bool {
        for i in 0..8 {
            self.line(DATA, b >> (7 - i) & 1 != 0);
            self.line(CLOCK, true);
            self.line(CLOCK, false);
        }
        self.line(DATA, true);
        self.line(CLOCK, true);
        let taken = pin(DATA).read32(4) & 1 == 0;
        self.line(CLOCK, false);
        taken
    }

    fn read_byte(&self, last: bool) -> u8 {
        self.line(DATA, true);
        let mut v = 0;
        for _ in 0..8 {
            self.line(CLOCK, true);
            v = v << 1 | (pin(DATA).read32(4) & 1) as u8;
            self.line(CLOCK, false);
        }
        self.line(DATA, last);
        self.line(CLOCK, true);
        self.line(CLOCK, false);
        self.line(DATA, true);
        v
    }

    fn read(&self, chip: u8, register: u8) -> Option<u16> {
        self.start();
        if !(self.byte(chip << 1) && self.byte(register)) {
            self.stop();
            return None;
        }
        self.start();
        if !self.byte(chip << 1 | 1) {
            self.stop();
            return None;
        }
        let v = (self.read_byte(false) as u16) << 8 | self.read_byte(true) as u16;
        self.stop();
        Some(v)
    }

    fn write(&self, chip: u8, register: u8, value: u16) -> bool {
        self.start();
        let ok = self.byte(chip << 1) && self.byte(register) && self.byte((value >> 8) as u8) && self.byte(value as u8);
        self.stop();
        ok
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        pin(DATA).write32(0, self.before[0]);
        pin(CLOCK).write32(0, self.before[1]);
    }
}

// ------------------------------------------------------------ the chip

/// A field of a register, as the driver numbers them: register, first bit,
/// width - 1.
type Field = u16;
const POWER_DOWN: Field = 0x0000;
const RESET: Field = 0x0010;
const AMPLIFIER: Field = 0x0030;
const BOOST: Field = 0x0040;
const CONFIGURED: Field = 0x0120;
const RATE: Field = 0x0203;
const DELAY: Field = 0x0255;
const FRAME_SYNC: Field = 0x0480;
const CLOCKS_STABLE: Field = 0x1060;
const STATE: Field = 0x1433;
const GAIN: Field = 0x5F63;
const PROFILE: Field = 0xE00F;
const STEP: Field = 0xE10F;
/// of the signal processor that this chip does not have; the driver writes
/// them all the same
const DSP_RESET: Field = 0x9000;
const DSP_MEMORY: Field = 0x9011;

struct Chip<'a> {
    bus: &'a Bus,
    at: u8,
}

fn mask(f: Field) -> u16 {
    (((1u32 << ((f & 15) + 1)) - 1) << (f >> 4 & 15)) as u16
}

impl Chip<'_> {
    fn read(&self, register: u8) -> Result<u16, String> {
        self.bus.read(self.at, register).ok_or_else(|| format!("amplifier {:#x} does not answer", self.at))
    }

    fn write(&self, register: u8, value: u16) -> Result<(), String> {
        if self.bus.write(self.at, register, value) { Ok(()) } else { Err(format!("amplifier {:#x} does not answer", self.at)) }
    }

    fn get(&self, f: Field) -> Result<u16, String> {
        Ok((self.read((f >> 8) as u8)? & mask(f)) >> (f >> 4 & 15))
    }

    /// Sets a field; written only if it changes, unless `always`.
    fn set(&self, f: Field, value: u16, always: bool) -> Result<(), String> {
        let old = self.read((f >> 8) as u8)?;
        let new = old & !mask(f) | value << (f >> 4 & 15) & mask(f);
        if new != old || always { self.write((f >> 8) as u8, new) } else { Ok(()) }
    }

    /// The driver's tfa_reset: to the state after power-on.
    fn reset(&self) -> Result<(), String> {
        if self.get(STATE)? != 0 {
            self.set(AMPLIFIER, 0, true)?;
            self.set(POWER_DOWN, 1, false)?;
            self.set(AMPLIFIER, 0, true)?;
        }
        self.set(RESET, 1, true)?;
        self.set(CONFIGURED, 0, true)
    }

    /// The items of a list in the file that set registers: fields (kind
    /// 16) and masked registers (kind 2), up to the first item of a kind in
    /// `end`.
    fn settings(&self, file: &[u8], list: usize, count: usize, end: &[u8]) -> Result<(), String> {
        for k in 0..count {
            let Some((kind, at)) = entry(file, list + 4 * k) else { break };
            if end.contains(&kind) {
                break;
            }
            let half = |o: usize| file.get(at + o..at + o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
            match kind {
                16 => {
                    let (Some(value), Some(field)) = (half(0), half(2)) else { continue };
                    self.set(field, value, false)?;
                }
                2 => {
                    let (Some(&register), Some(value), Some(mask)) = (file.get(at), half(1), half(3)) else { continue };
                    let old = self.read(register)?;
                    self.write(register, old & !mask | value & mask)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// From reset to playing what comes over the wires, in the driver's
    /// order (tfa_dev_start, cold). The wires' clocks must be running.
    fn start(&self, file: &[u8], gain: u16) -> Result<(), String> {
        let revision = self.read(3)?;
        if revision & 0xFF != 0x73 {
            return Err(format!("amplifier {:#x} is not a TFA9873 ({revision:#x})", self.at));
        }
        let (device, count) = device(file, self.at).ok_or("the amplifiers' file does not know this amplifier")?;
        let (profile, profile_count, number) = profile(file, device, count, b"speaker").ok_or("the amplifiers' file has no speaker profile")?;
        if self.get(CONFIGURED)? != 0 {
            self.reset()?; // it has been in use
        }
        let (rate, delay) = (self.get(RATE)?, self.get(DELAY)?);
        // tfa98xx_init, and the chip's own part of it
        self.write(0, 1 << 1)?;
        self.set(DSP_RESET, 1, true)?;
        self.write(0x0F, 0x5A6B)?; // the hidden registers
        let key = self.read(0xFB)?;
        self.write(0xA0, key ^ 0x5A)?;
        self.write(0x0F, 0x5A6B)?;
        self.write(0xA1, 0x5A)?;
        // the makers' best settings for each revision
        let best: &[(u8, u16)] = match revision {
            0x0A73 => &[
                (0x02, 0x0628), (0x4C, 0x00E9), (0x52, 0x17D0), (0x56, 0x0011), (0x58, 0x0200), (0x59, 0x0001),
                (0x5F, 0x0180), (0x61, 0x0183), (0x63, 0x055A), (0x65, 0x0542), (0x6F, 0x00A3), (0x70, 0xA3FB),
                (0x71, 0x007E), (0x83, 0x009A), (0x84, 0x0211), (0x85, 0x0382), (0x8C, 0x0210), (0xD5, 0x0000),
            ],
            0x0B73 => &[
                (0x02, 0x0628), (0x61, 0x0183), (0x63, 0x005A), (0x6F, 0x0082), (0x70, 0xA3EB), (0x71, 0x107E),
                (0x73, 0x0187), (0x83, 0x071C), (0x85, 0x0380), (0xD5, 0x004D),
            ],
            _ => &[],
        };
        best.iter().try_for_each(|&(register, value)| self.write(register, value))?;
        self.set(FRAME_SYNC, 0, true)?;
        self.set(RATE, rate, false)?;
        self.set(DELAY, delay, false)?;
        // the phone's settings: for the amplifier, then for the speaker
        self.settings(file, device + 12, count, &[5, 4, 1])?;
        self.settings(file, profile + 8, profile_count, &[17])?;
        // ours: how loud, and without the voltage booster (loud enough, and
        // gentle on a speaker nobody watches over)
        self.set(GAIN, gain, false)?;
        self.set(BOOST, 0, false)?;
        self.set(CONFIGURED, 1, false)?;
        self.set(POWER_DOWN, 0, false)?;
        let end = cpu::time_ms() + 3000;
        while self.get(CLOCKS_STABLE)? != 1 {
            if cpu::time_ms() > end {
                return Err(format!("amplifier {:#x} sees no clock ({:#x} {:#x})", self.at, self.read(0x10)?, self.read(0x11)?));
            }
            super::pause();
        }
        self.set(DSP_MEMORY, 1, false)?;
        self.write(0x91, 512)?;
        self.set(DSP_RESET, 0, true)?;
        self.set(PROFILE, number + 1, true)?;
        self.set(STEP, 1, true)?;
        // operating
        self.set(POWER_DOWN, 0, false)?;
        self.set(CONFIGURED, 1, false)?;
        self.set(AMPLIFIER, 1, false)?;
        self.set(PROFILE, number + 1, true)?;
        self.set(STEP, 1, true)?;
        let end = cpu::time_ms() + 1000;
        while self.get(STATE)? != 9 {
            if cpu::time_ms() > end {
                return Err(format!("amplifier {:#x} stays in state {}", self.at, self.get(STATE)?));
            }
            super::pause();
        }
        Ok(())
    }
}

/// An entry of a list in the file: its kind, and where it points.
fn entry(file: &[u8], at: usize) -> Option<(u8, usize)> {
    let v = u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?);
    Some(((v >> 24) as u8, (v & 0xFF_FFFF) as usize))
}

/// The list of the amplifier at bus address `at`: where, and how long.
fn device(file: &[u8], at: u8) -> Option<(usize, usize)> {
    if file.get(..2)? != b"PM" {
        return None;
    }
    let count = u16::from_le_bytes([*file.get(40)?, *file.get(41)?]) as usize;
    (0..count).find_map(|i| {
        let (kind, list) = entry(file, 46 + 4 * i)?;
        (kind == 0 && *file.get(list + 2)? == at).then_some((list, *file.get(list)? as usize))
    })
}

/// The profile `name` of an amplifier: where its list is, how many items
/// it has, and its place among the profiles.
fn profile(file: &[u8], device: usize, count: usize, name: &[u8]) -> Option<(usize, usize, u16)> {
    let mut number = 0;
    for k in 0..count {
        let (kind, at) = entry(file, device + 12 + 4 * k)?;
        if kind != 1 {
            continue;
        }
        let (name_kind, name_at) = entry(file, at + 4)?;
        let text = file.get(name_at..)?;
        if name_kind == 3 && text.starts_with(name) && text.get(name.len()) == Some(&0) {
            return Some((at, (*file.get(at)? as usize).saturating_sub(1), number));
        }
        number += 1;
    }
    None
}

pub fn present() -> bool {
    firmware::file("tfa98xx.cnt").is_some()
}

/// Starts both amplifiers; says what happened to each.
pub fn start(gain: u16) -> [Result<(), String>; 2] {
    let Some(file) = firmware::file("tfa98xx.cnt") else {
        return [Err(String::from("no tfa98xx.cnt")), Err(String::from("no tfa98xx.cnt"))];
    };
    let bus = Bus::new();
    [0x34, 0x35].map(|at| Chip { bus: &bus, at }.start(file, gain))
}

/// For a report: both amplifiers' status registers.
pub fn status() -> String {
    let bus = Bus::new();
    let mut text = String::new();
    for at in [0x34, 0x35] {
        let r = [0x00, 0x10, 0x11, 0x13, 0x14, 0x5F].map(|r| bus.read(at, r).unwrap_or(0xFFFF));
        text.push_str(&format!("{at:#x}: {r:04x?} "));
    }
    text
}

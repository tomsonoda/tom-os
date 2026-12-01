// SPDX-License-Identifier: GPL-2.0-only
//! The power management chips' registers, through the bus they are on
//! (SPMI): the radio needs a clock and a supply that the boot loader leaves
//! off.

use alloc::format;
use alloc::string::String;

use super::super::mmio::Registers;
use super::super::qcom::wait_for;

const CORE: usize = 0xC40_0000;
const CHANNELS: usize = 0xC50_0000;
const OWNERS: usize = 0xC42_D000;

/// The channel that leads to a chip's block of 256 registers, if it is ours.
fn channel(chip: u32, block: u32) -> Option<usize> {
    // SAFETY: the bus controller's registers
    let (core, owners) = unsafe { (Registers::new(CORE), Registers::new(OWNERS)) };
    if core.read32(0) >> 28 != 7 {
        return None;
    }
    let count = (core.read32(4) & 0x7FF) as usize;
    (0..count).find(|&i| {
        let entry = core.read32(0x2000 + 4 * i);
        entry != 0 && entry >> 8 & 0xFFF == (chip << 8 | block) && owners.read32(4 * i) & 7 == 0
    })
}

/// Writes one register of a chip.
fn write(chip: u32, register: u32, value: u8) -> Result<(), String> {
    let problem = || format!("power chip {chip} register {register:#x} refused");
    let i = channel(chip, register >> 8).ok_or_else(problem)?;
    // SAFETY: a channel of the bus controller's
    let c = unsafe { Registers::new(CHANNELS + 0x1000 * i) };
    c.write32(0x10, value as u32);
    c.write32(0, (register & 0xFF) << 4); // write one byte
    if wait_for(20, || c.read32(8) & 1 != 0) && c.read32(8) == 1 { Ok(()) } else { Err(problem()) }
}

/// The radio's sleep clock (without it, its firmware gives up as soon as it
/// receives something), from a pin of the PMK8550, as Android sets it up;
/// and the supply of its transmitter, switched by a pin of the PMR735B.
pub fn radio_on() -> Result<(), String> {
    let clock = [(0x41, 0), (0x42, 5), (0x43, 0), (0x44, 2), (0x40, 1), (0x46, 0x80)];
    let supply = [(0x41, 0), (0x42, 5), (0x44, 0x80), (0x40, 1), (0x46, 0x80)];
    clock.into_iter().try_for_each(|(r, v)| write(0, 0xBC00 + r, v))?;
    supply.into_iter().try_for_each(|(r, v)| write(5, 0x8800 + r, v))
}

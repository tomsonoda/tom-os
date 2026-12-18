// SPDX-License-Identifier: GPL-2.0-only
//! The sound card: Intel AC'97 (QEMU -device AC97). Output is 48 kHz,
//! 16-bit stereo. A ring of 32 DMA buffers is kept filled a little ahead of
//! the play position by `poll`, which runs from the scheduler's tick; no
//! interrupts are used. What to play comes from the synthesizer (sound.rs).

use alloc::alloc::{Layout, alloc_zeroed};

use super::pci::{self, inb, inl, inw, outb, outl, outw};
use crate::cpu;
use crate::rt::KCell;

const BUFFERS: usize = 32;
/// frames per DMA buffer: 10.7 ms
const FRAMES: usize = 512;
/// buffers mixed ahead of the play position: about 85 ms
const AHEAD: usize = 8;

// bus master registers, PCM out channel
const PO_BDBAR: u16 = 0x10;
const PO_CIV: u16 = 0x14;
const PO_LVI: u16 = 0x15;
const PO_SR: u16 = 0x16;
const PO_CR: u16 = 0x1B;
const GLOB_CNT: u16 = 0x2C;
const GLOB_STA: u16 = 0x30;

/// One entry of the buffer descriptor list the device reads.
#[repr(C)]
struct Descriptor {
    addr: u32,
    /// 16-bit samples in the buffer (both channels)
    samples: u16,
    flags: u16,
}

struct Card {
    /// the device's bus master ports
    io: u16,
    /// the DMA buffers: BUFFERS * FRAMES * 2 samples, never freed
    buffers: *mut i16,
    /// the next buffer to fill
    filled: usize,
}

static CARD: KCell<Option<Card>> = KCell::new(None);

/// Called when threads can be started (nothing to do here).
pub fn start() {}

/// (No volume buttons here.)
/// How full the battery is (percent), and whether it is charging: not
/// known here.
pub fn battery() -> Option<(u8, bool)> {
    None
}

/// The power drawn from the battery: not known here.
pub fn battery_drawn() -> Option<[(u32, u64); 2]> {
    None
}

pub fn volume_shown() -> Option<(usize, usize)> {
    None
}

pub fn name() -> &'static str {
    "AC'97, 48 kHz stereo"
}

/// Finds and starts the sound card; false if there is none.
pub fn init() -> bool {
    let Some((bus, dev)) = pci::find(0x8086, 0x2415) else { return false }; // Intel 82801AA AC'97
    let mixer = (pci::pci_read(bus, dev, 0, 0x10) & !3) as u16;
    let io = (pci::pci_read(bus, dev, 0, 0x14) & !3) as u16;
    pci::pci_write(bus, dev, 0, 0x04, pci::pci_read(bus, dev, 0, 0x04) | 0x05); // I/O + bus master

    // SAFETY: both layouts have a non-zero size
    let (list, buffers) = unsafe {
        (
            alloc_zeroed(Layout::new::<[Descriptor; BUFFERS]>()) as *mut Descriptor,
            alloc_zeroed(Layout::new::<[i16; BUFFERS * FRAMES * 2]>()) as *mut i16,
        )
    };
    // the device takes 32-bit addresses; the heap lies below 4 GiB
    if list.is_null() || buffers.is_null() || buffers as usize > 0xFFFF_0000 || list as usize > 0xFFFF_0000 {
        return false;
    }
    // SAFETY: the device's ports, as given by its configuration space, and
    // the list allocated above
    unsafe {
        outl(io + GLOB_CNT, 0x2); // cold reset done: codec running
        let end = cpu::time_ms() + 200;
        while inl(io + GLOB_STA) & 0x100 == 0 && cpu::time_ms() < end {}
        outw(mixer, 0); // reset the mixer
        outw(mixer + 0x02, 0x0000); // master volume: 0 dB, unmuted
        outw(mixer + 0x18, 0x0808); // PCM out volume: 0 dB
        for i in 0..BUFFERS {
            list.add(i).write(Descriptor { addr: buffers.add(i * FRAMES * 2) as u32, samples: (FRAMES * 2) as u16, flags: 0 });
        }
        outb(io + PO_CR, 0x02); // reset the channel
        let mut tries = 0;
        while tries < 1000 && inb(io + PO_CR) & 0x02 != 0 {
            tries += 1;
        }
        outl(io + PO_BDBAR, list as u32);
        outb(io + PO_LVI, (BUFFERS - 1) as u8);
        outb(io + PO_CR, 0x01); // run
    }
    CARD.with(|c| *c = Some(Card { io, buffers, filled: 0 }));
    true
}

impl Card {
    /// Fills buffer `index` with what `mix` gives.
    fn fill(&mut self, index: usize, mix: &mut dyn FnMut(&mut [i16])) {
        let mut frames = [0i16; FRAMES];
        mix(&mut frames);
        for (f, &s) in frames.iter().enumerate() {
            // SAFETY: index < BUFFERS and f < FRAMES, inside the DMA
            // buffers; the device only reads them
            unsafe {
                let out = self.buffers.add((index * FRAMES + f) * 2);
                out.write_volatile(s);
                out.add(1).write_volatile(s);
            }
        }
    }

    fn poll(&mut self, mix: &mut dyn FnMut(&mut [i16])) {
        // SAFETY: the device's own ports
        let playing = (unsafe { inb(self.io + PO_CIV) } & 31) as usize;
        while self.filled.wrapping_sub(playing) & 31 < AHEAD {
            if self.filled == playing {
                // fell behind: skip to just after the play position
                self.filled = (playing + 1) & 31;
                continue;
            }
            self.fill(self.filled, mix);
            self.filled = (self.filled + 1) & 31;
        }
        unsafe {
            // never let the device reach the last valid buffer: it would stop
            outb(self.io + PO_LVI, (playing.wrapping_sub(1) & 31) as u8);
            let status = inw(self.io + PO_SR);
            if status & 0x1C != 0 {
                outw(self.io + PO_SR, status & 0x1C); // clear status bits
            }
            if status & 0x01 != 0 {
                outb(self.io + PO_CR, 0x01); // halted: run again
            }
        }
    }
}

/// Keeps the output buffers filled with what `mix` gives (mono).
pub fn poll(mix: &mut dyn FnMut(&mut [i16])) {
    CARD.try_with(|c| {
        if let Some(c) = c {
            c.poll(mix);
        }
    });
}

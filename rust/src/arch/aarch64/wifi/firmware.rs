// SPDX-License-Identifier: GPL-2.0-only
//! The radio's firmware. It is the phone maker's, so it is not part of
//! tom-os: whoever builds an image for their own phone can add it
//! (tools/phone_firmware.py, `make phone FIRMWARE=...`).
//!
//! A pack: "TOMFW1\0\0", how many files (8 bytes), and for each its name (24
//! bytes), where it is in the pack and how long (8 bytes each).

unsafe extern "C" {
    /// The pack (linker.ld); empty without one.
    static __firmware_start: u8;
    static __firmware_end: u8;
}

fn pack() -> &'static [u8] {
    let start = &raw const __firmware_start;
    let len = &raw const __firmware_end as usize - start as usize;
    // SAFETY: part of the kernel image, never written
    unsafe { core::slice::from_raw_parts(start, len) }
}

fn number(p: &[u8], at: usize) -> Option<usize> {
    Some(u64::from_le_bytes(p.get(at..at + 8)?.try_into().ok()?) as usize)
}

pub fn file(name: &str) -> Option<&'static [u8]> {
    let p = pack();
    if p.get(..8)? != b"TOMFW1\0\0" {
        return None;
    }
    (0..number(p, 8)?).find_map(|i| {
        let entry = p.get(16 + 40 * i..56 + 40 * i)?;
        let len = entry[..24].iter().position(|&b| b == 0).unwrap_or(24);
        if &entry[..len] != name.as_bytes() {
            return None;
        }
        let at = number(entry, 24)?;
        p.get(at..at.checked_add(number(entry, 32)?)?)
    })
}

pub fn present() -> bool {
    file("wpss.mdt").is_some()
}

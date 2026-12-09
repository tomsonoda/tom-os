// SPDX-License-Identifier: GPL-2.0-only
//! 64-bit ARM (aarch64), on the "virt" machine that QEMU and other virtual
//! machine monitors provide: a device tree, a PL011 serial port, the ARM
//! generic timer and interrupt controller, and virtio devices with
//! memory-mapped registers.

pub mod boot;
pub mod cpu;
pub mod display;
pub mod input;
pub mod llm;
mod debug;
mod fdt;
mod mmio;
mod pci;
mod qcom;
pub mod smp;
pub mod serial;
pub mod sound;
pub mod thread;
mod touch;
mod ufs;
mod usb;
pub mod virtio;
mod wifi;
mod audio;

/// The disk to keep things on, if there is one, or what is wrong with it.
pub fn storage() -> Option<Result<alloc::boxed::Box<dyn crate::snapshot::Disk>, alloc::string::String>> {
    Some(ufs::open()?.map(|u| alloc::boxed::Box::new(u) as _))
}

/// Joins the Wi-Fi network that was used last.
pub fn wifi_start() {
    wifi::start();
}

/// The `/wifi` command.
pub fn wifi(name: &str) {
    wifi::command(name);
}

/// A network card that is not virtio: a phone's USB port. (Our address,
/// that of the computer at the other end, and the network mask.)
pub fn network_card(ip: u32, peer: u32, mask: u32) -> Option<alloc::boxed::Box<dyn crate::net::Card>> {
    usb::card(ip, peer, mask)
}

/// A debugger's datagram to `port`; returns the answer, if there is one.
pub fn debug_request(port: u16, data: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    (port == debug::PORT).then(|| debug::request(data)).flatten()
}

/// Waits until what was written is kept (it is, when `flush` returns).
/// Random bytes from the CPU (RNDR) or the phone's random number generator;
/// how many, and from what.
pub fn random(out: &mut [u8]) -> (usize, &'static str) {
    use core::arch::asm;
    let features: u64;
    // SAFETY: reading an ID register has no side effects
    unsafe { asm!("mrs {}, id_aa64isar0_el1", out(reg) features, options(nomem, nostack, preserves_flags)) };
    if features >> 60 != 0 {
        let mut n = 0;
        for chunk in out.chunks_mut(8) {
            let (v, ok): (u64, u64);
            // SAFETY: the CPU says it has RNDR (s3_3_c2_c4_0); it only gives a number
            unsafe { asm!("mrs {v}, s3_3_c2_c4_0", "cset {ok}, ne", v = out(reg) v, ok = out(reg) ok, options(nomem, nostack)) };
            if ok == 0 {
                break;
            }
            chunk.copy_from_slice(&v.to_le_bytes()[..chunk.len()]);
            n += chunk.len();
        }
        if n > 0 {
            return (n, "the CPU (RNDR)");
        }
    }
    qcom::random(out)
}

pub fn storage_wait() -> Result<(), alloc::string::String> {
    Ok(())
}

/// Lets the user take a file out of tom-os (there is no way here).
pub fn offer_file(_name: &str, _data: &[u8]) -> bool {
    false
}

/// Asks the user for a file from outside of tom-os (there is no way here).
pub fn pick_file(_max: usize) -> Option<Option<alloc::vec::Vec<u8>>> {
    None
}

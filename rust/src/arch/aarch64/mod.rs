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
pub mod serial;
pub mod sound;
pub mod thread;
mod touch;
mod usb;
pub mod virtio;

/// A network card that is not virtio: a phone's USB port. (Our address,
/// that of the computer at the other end, and the network mask.)
pub fn network_card(ip: u32, peer: u32, mask: u32) -> Option<alloc::boxed::Box<dyn crate::net::Card>> {
    usb::card(ip, peer, mask)
}

/// A debugger's datagram to `port`; returns the answer, if there is one.
pub fn debug_request(port: u16, data: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    // (on the phone this is for, where the network is the USB cable)
    (port == debug::PORT && usb::is_card()).then(|| debug::request(data)).flatten()
}

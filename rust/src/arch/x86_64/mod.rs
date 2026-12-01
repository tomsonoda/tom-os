// SPDX-License-Identifier: GPL-2.0-only
//! The PC (x86-64): started by a Multiboot loader, with the classic PC
//! devices and PCI.

pub mod boot;
pub mod cpu;
pub mod display;
pub mod input;
pub mod llm;
mod pci;
pub mod serial;
pub mod sound;
pub mod thread;
pub mod virtio;

/// A network card that is not virtio (this machine has none).
pub fn network_card(_ip: u32, _peer: u32, _mask: u32) -> Option<alloc::boxed::Box<dyn crate::net::Card>> {
    None
}

/// A debugger's datagram (there is nothing to debug this way here).
pub fn debug_request(_port: u16, _data: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    None
}

/// The `/wifi` command (there is none here).
pub fn wifi(_name: &str) {
    crate::kprint!("this machine has no Wi-Fi that tom-os can use\n");
}

/// The disk to keep things on (there is none here that may be used).
pub fn storage() -> Option<Result<alloc::boxed::Box<dyn crate::snapshot::Disk>, alloc::string::String>> {
    None
}

/// Joins the Wi-Fi network that was used last (there is none).
pub fn wifi_start() {}

/// Waits until what was written is kept (it is, when `flush` returns).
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

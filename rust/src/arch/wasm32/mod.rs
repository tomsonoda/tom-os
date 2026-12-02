// SPDX-License-Identifier: GPL-2.0-only
//! The browser: tom-os compiled to WebAssembly, with a web page as the
//! machine (web/tomos.js). The page's canvas is the display, its events
//! are the keyboard and pointer, and it carries requests to the LLM.
//!
//! WebAssembly has one call stack and cannot switch stacks or block, so
//! the build is passed through Binaryen's "asyncify", which lets a call to
//! the page unwind the stack into a buffer and rewind it later. That is how
//! threads are switched and how the kernel waits.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::snapshot::BLOCK;

pub mod boot;
pub mod cpu;
pub mod display;
pub mod input;
pub mod llm;
pub mod serial;
pub mod sound;
pub mod thread;
pub mod virtio;

/// What the page provides (the imports of the WebAssembly module).
mod js {
    #[link(wasm_import_module = "env")]
    unsafe extern "C" {
        pub safe fn js_now() -> f64;
        pub safe fn js_unix_time() -> f64;
        pub safe fn js_random() -> f64;
        /// Fills memory with random bytes (crypto.getRandomValues).
        pub fn js_random_fill(out: *mut u8, len: usize);
        /// Leaves thread `from` and continues thread `to` (addresses of
        /// their control blocks, see thread.rs).
        pub safe fn js_switch(from: u32, to: u32);
        /// Returns to the page for `ms` milliseconds or until an event.
        pub safe fn js_wait(current: u32, ms: u32);
        pub safe fn js_power(kind: u32);
        pub safe fn js_serial_put(c: u32);
        pub safe fn js_serial_get() -> i32;
        /// The kernel arguments; returns their length.
        pub fn js_cmdline(out: *mut u8, max: usize) -> usize;
        /// The next input event into `out`; returns its kind (0: none).
        pub fn js_event(out: *mut i32) -> i32;
        /// The text of the last text event.
        pub fn js_event_text(out: *mut u8, max: usize) -> usize;
        /// The picture: `w` x `h` pixels at `pixels`.
        pub fn js_mode(pixels: *const u32, w: u32, h: u32);
        pub safe fn js_present(x0: u32, y0: u32, x1: u32, y1: u32);
        /// Starts a chat request with this JSON body.
        pub fn js_llm_start(body: *const u8, len: usize);
        /// -1 while the request is under way, else the length of the answer.
        pub safe fn js_llm_poll() -> i32;
        /// The HTTP status of the answer; 0 if the request failed (the
        /// answer is then the reason).
        pub safe fn js_llm_status() -> i32;
        pub fn js_llm_read(out: *mut u8);
        pub safe fn js_llm_abort();
        /// Offers the user a file to save or share (copies it).
        pub fn js_file_offer(name: *const u8, name_len: usize, data: *const u8, len: usize);
        /// Asks the user for a file of at most `max` bytes.
        pub safe fn js_file_pick(max: usize);
        /// -1: not chosen yet, -2: none, else the length.
        pub safe fn js_file_poll() -> i32;
        pub fn js_file_read(out: *mut u8);
        pub safe fn js_file_cancel();
        /// The size of the disk; 0 if there is none.
        pub safe fn js_disk_blocks() -> usize;
        pub fn js_disk_read(at: usize, out: *mut u8, count: usize);
        pub fn js_disk_write(at: usize, data: *const u8, count: usize);
        pub safe fn js_disk_flush();
        /// 0: all is kept, 1: being written, 2: the last save failed.
        pub safe fn js_disk_state() -> i32;
        /// What went wrong; returns the length.
        pub fn js_disk_trouble(out: *mut u8, max: usize) -> usize;
    }
}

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

/// Lets the user take a file out of tom-os; false if this machine has no way.
pub fn offer_file(name: &str, data: &[u8]) -> bool {
    // SAFETY: the page copies both before this returns
    unsafe { js::js_file_offer(name.as_ptr(), name.len(), data.as_ptr(), data.len()) };
    true
}

/// Asks the user for a file from outside of tom-os. None: this machine has
/// no way; Some(None): the user chose none.
pub fn pick_file(max: usize) -> Option<Option<Vec<u8>>> {
    js::js_file_pick(max);
    let len = loop {
        match js::js_file_poll() {
            -1 if crate::console::break_pending() => {
                js::js_file_cancel();
                return Some(None);
            }
            -1 => crate::sched::idle(),
            n => break usize::try_from(n).ok().filter(|&n| n <= max),
        }
    };
    Some(len.map(|len| {
        let mut data = vec![0u8; len];
        // SAFETY: the page writes exactly the `len` bytes it announced
        unsafe { js::js_file_read(data.as_mut_ptr()) };
        data
    }))
}

/// What tom-os keeps is in the browser's storage (web/disk.js).
struct PageDisk;

impl crate::snapshot::Disk for PageDisk {
    fn blocks(&self) -> usize {
        js::js_disk_blocks()
    }
    fn read(&mut self, at: usize, data: &mut [u8]) -> Result<(), String> {
        let count = self.count(at, data.len())?;
        // SAFETY: the page writes `count` whole blocks, the length of `data`
        unsafe { js::js_disk_read(at, data.as_mut_ptr(), count) };
        Ok(())
    }
    fn write(&mut self, at: usize, data: &[u8]) -> Result<(), String> {
        let count = self.count(at, data.len())?;
        // SAFETY: the page copies `count` whole blocks, the length of `data`
        unsafe { js::js_disk_write(at, data.as_ptr(), count) };
        Ok(())
    }
    /// Only starts it: see `storage_wait`.
    fn flush(&mut self) -> Result<(), String> {
        js::js_disk_flush();
        Ok(())
    }
}

impl PageDisk {
    fn count(&self, at: usize, len: usize) -> Result<usize, String> {
        let count = len / BLOCK;
        let inside = len % BLOCK == 0 && at.checked_add(count).is_some_and(|end| end <= js::js_disk_blocks());
        inside.then_some(count).ok_or_else(|| String::from("outside the disk"))
    }
}

fn storage_trouble() -> String {
    let mut text = vec![0u8; 200];
    // SAFETY: the page writes at most that many bytes
    let len = unsafe { js::js_disk_trouble(text.as_mut_ptr(), text.len()) }.min(text.len());
    crate::rt::plain_line(&text[..len])
}

/// The disk to keep things on, or why there is none.
pub fn storage() -> Option<Result<Box<dyn crate::snapshot::Disk>, String>> {
    Some(if js::js_disk_blocks() == 0 { Err(storage_trouble()) } else { Ok(Box::new(PageDisk)) })
}

/// Waits until the browser has kept what was written. Lets other threads
/// run, so nothing may be borrowed.
pub fn storage_wait() -> Result<(), String> {
    while js::js_disk_state() == 1 {
        crate::sched::idle();
    }
    if js::js_disk_state() == 2 { Err(storage_trouble()) } else { Ok(()) }
}

/// Joins the Wi-Fi network that was used last (there is none).
pub fn wifi_start() {}

/// Random bytes from the browser; how many, and from what.
pub fn random(out: &mut [u8]) -> (usize, &'static str) {
    // SAFETY: the page writes exactly `len` bytes there
    unsafe { js::js_random_fill(out.as_mut_ptr(), out.len()) };
    (out.len(), "the browser (crypto.getRandomValues)")
}

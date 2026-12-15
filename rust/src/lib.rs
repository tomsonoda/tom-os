// SPDX-License-Identifier: GPL-2.0-only
//! The tom-os kernel. Everything is Rust except the boot code and the
//! thread switch (arch/x86_64/boot.asm).
#![no_std]
// the browser version has no network card or sound card to drive
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

extern crate alloc;

pub mod rt;

mod arch;
pub(crate) use arch::cpu;

mod agent;
mod claude;
mod apps;
mod console;
mod dhcp;
mod fs;
mod games;
mod gfx;
mod home;
mod http;
use tomos_llm::json;
use tomos_llm as llm;
mod lua;
mod mem;
mod mirror;
mod net;
mod package;
mod pass;
mod run;
mod sched;
mod sha256;
mod sha512;
mod curve25519;
mod cipher;
mod keccak;
mod mlkem;
mod mldsa;
mod rsa;
mod x509;
mod roots;
mod tls;
mod dns;
mod random;
mod apikey;
mod share;
mod shell;
mod snapshot;
mod sound;
mod start;
mod store;
mod tcp;
mod vault;
mod virtio;
mod virtio_net;
mod virtio_rng;
mod wm;
#[cfg(target_arch = "aarch64")]
mod wpa;

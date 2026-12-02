// SPDX-License-Identifier: GPL-2.0-only
//! Tests of parts of the kernel that need no machine, run on the computer
//! it is built on: `make test-host`.
#![allow(dead_code)]
extern crate alloc;
#[path = "../../rust/src/dhcp.rs"]
mod dhcp;
#[path = "../../rust/src/snapshot.rs"]
mod snapshot;
#[path = "../../rust/src/wpa.rs"]
mod wpa;
#[path = "../../rust/src/package.rs"]
mod package;
#[path = "../../rust/src/pass.rs"]
mod pass;
#[path = "../../rust/src/sha256.rs"]
mod sha256;
#[path = "../../rust/src/sha512.rs"]
mod sha512;
#[path = "../../rust/src/curve25519.rs"]
mod curve25519;
#[path = "../../rust/src/cipher.rs"]
mod cipher;
#[path = "../../rust/src/vault.rs"]
mod vault;

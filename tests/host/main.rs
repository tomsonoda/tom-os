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

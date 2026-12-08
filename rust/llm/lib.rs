// SPDX-License-Identifier: GPL-2.0-only
//! The language model engine and the JSON it speaks, as a crate of their
//! own (see Cargo.toml for why). The sources stay with the kernel's.
#![no_std]
#![allow(unexpected_cfgs)]
extern crate alloc;

#[path = "../src/json.rs"]
pub mod json;
#[path = "../src/llm/mod.rs"]
mod llm;
pub use llm::*;

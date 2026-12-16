// SPDX-License-Identifier: GPL-2.0-only
//! A language model run on the machine itself, without a network.
//! The engine is written here from the model's description; it reads
//! GGUF files as llama.cpp writes them.

pub mod gguf;
pub mod math;
pub mod quant;
pub mod qwen4;
pub mod tokenizer;
pub mod unicode;
pub mod chat;
pub mod sample;
pub mod draft;
pub mod experts;
pub mod kept;
pub mod list;

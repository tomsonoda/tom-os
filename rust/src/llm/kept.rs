// SPDX-License-Identifier: GPL-2.0-only
//! The state after the system message, kept behind the model file so that
//! the message need not be read again: where it is, how it is told from
//! another model's, and which tokens it covers. The phone writes and reads
//! it (arch/aarch64/llm.rs); tests/host/llm_run.rs can make it ahead, on a
//! computer, to go onto the phone with the model.
//!
//!   one block of 4096 bytes: MAGIC, the key, the number of tokens, the
//!     number of bytes of the state (u64 each)
//!   the tokens (u32 each), to a multiple of 4096
//!   the state (qwen4::Saved::pieces), to a multiple of 4096

use super::gguf::Header;
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"TOMLLMS2";
pub const BLOCK: usize = 4096;
/// the token that begins each turn
const IM_START: u32 = 248045;

/// Where it is on the partition that begins with the model file: behind
/// the file (after the table, which is its last tensor).
pub fn at(h: &Header) -> u64 {
    let end = h.tensors.iter().map(|t| t.offset + t.bytes() as u64).max().unwrap_or(0);
    (end + (1 << 30)).next_multiple_of(1 << 30)
}

/// A number that tells this model from others; `fine`: how many experts
/// are used in a finer copy (the state depends on that).
pub fn key(h: &Header, n_expert: usize, fine: u64) -> u64 {
    let end = h.tensors.iter().map(|t| t.offset + t.bytes() as u64).max().unwrap_or(0);
    let mut key = 0xcbf29ce484222325u64;
    for v in [end, h.data, h.tensors.len() as u64, n_expert as u64] {
        key = (key ^ v).wrapping_mul(0x100000001b3);
    }
    if fine != 0 {
        key = (key ^ fine).wrapping_mul(0x100000001b3);
    }
    key
}

/// The end of the first system message in a prompt's tokens: the first
/// turn that is not a system message (the template puts the tools in a
/// system message of their own before the request's).
pub fn system_end(ids: &[u32]) -> Option<usize> {
    (2..ids.len().saturating_sub(1)).find(|&i| ids[0] == IM_START && ids[i] == IM_START && ids[i + 1] != ids[1]).filter(|&i| i > 2)
}

/// Where the last message of a prompt begins (its last turn but the one
/// the answer is written in): a point the next prompt is likely to go on
/// from, though the rest may then be another (a review asked of the work
/// so far and then taken out, an answer that comes back written otherwise).
pub fn last_message(ids: &[u32]) -> Option<usize> {
    let mut starts = ids.iter().enumerate().filter(|(_, t)| **t == IM_START).map(|(i, _)| i).rev();
    let answer = starts.next()?;
    starts.next().filter(|&m| m < answer)
}

/// The tokens to go by for a prompt that is `text` (`ids` as a whole),
/// when the model has `seen` some already: `ids` themselves if they begin
/// with what was seen. If they do not, but the text does begin with the
/// text of what was seen, the seen tokens followed by the rest of the text
/// in tokens of its own. (An answer that was cut off in the middle of a
/// line comes back with the line's end added: read as a whole, the last
/// token may then be another one, and all of the conversation would be
/// read again for it.) None: the prompt is another one.
pub fn go_on(seen: &[u32], ids: Vec<u32>, text: &[u8], decode: impl Fn(&[u32]) -> Vec<u8>, encode: impl Fn(&[u8]) -> Vec<u32>) -> Option<Vec<u32>> {
    if ids.starts_with(seen) {
        return Some(ids);
    }
    let had = decode(seen);
    text.starts_with(&had).then(|| [seen, &encode(&text[had.len()..])].concat())
}

/// The first block (`marked`: with MAGIC; without it nothing is found).
pub fn head(marked: bool, key: u64, tokens: usize, state: usize) -> Vec<u8> {
    let mut head = alloc::vec![0u8; BLOCK];
    if marked {
        head[..8].copy_from_slice(MAGIC);
    }
    head[8..16].copy_from_slice(&key.to_le_bytes());
    head[16..24].copy_from_slice(&(tokens as u64).to_le_bytes());
    head[24..32].copy_from_slice(&(state as u64).to_le_bytes());
    head
}

/// The tokens as they are kept.
pub fn tokens(tokens: &[u32]) -> Vec<u8> {
    let mut t: Vec<u8> = tokens.iter().flat_map(|t| t.to_le_bytes()).collect();
    t.resize(t.len().next_multiple_of(BLOCK), 0);
    t
}

// SPDX-License-Identifier: GPL-2.0-only
//! The routed experts of a model too big for the memory: kept in the
//! file, and read when a token is sent to them. As many as fit stay in
//! memory; a new one takes the place of the one unused for the longest.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::gguf::Header;
use super::qwen4::Experts;

const NONE: u32 = u32::MAX;

/// `read(file offset, to, bytes)`: whole blocks from a block boundary.
pub struct Cache<R: FnMut(u64, *mut u8, usize) -> Result<(), String>> {
    read: R,
    block: u64,
    /// of each layer's gate, up and down tensors: (where in the file,
    /// bytes of one expert)
    at: Vec<[(u64, usize); 3]>,
    n_expert: usize,
    /// the bytes kept for one of an expert's three parts (whole blocks)
    piece: usize,
    /// where each place for an expert is in memory
    places: Vec<usize>,
    /// place -> (layer, expert) in it
    owner: Vec<u32>,
    /// (layer, expert) -> its place
    slot: Vec<u32>,
    /// place -> the call that last used it
    used: Vec<u64>,
    clock: u64,
    pub hits: u64,
    pub misses: u64,
}

impl<R: FnMut(u64, *mut u8, usize) -> Result<(), String>> Cache<R> {
    /// `memory`: (address, bytes) the cache may use, all of it.
    pub fn new(h: &Header, n_layer: usize, n_expert: usize, memory: &[(usize, usize)], block: u64, read: R) -> Result<Self, String> {
        let mut at = Vec::new();
        let mut piece = 0;
        for l in 0..n_layer {
            let mut one = [(0u64, 0usize); 3];
            for (k, name) in ["gate", "up", "down"].iter().enumerate() {
                let name = format!("blk.{l}.ffn_{name}_exps.weight");
                let t = h.tensor(&name).ok_or(format!("tensor {name} missing"))?;
                one[k] = (t.offset, t.bytes() / n_expert);
                // the blocks an expert's part touches: one more than its size if it starts inside one
                piece = piece.max(one[k].1.next_multiple_of(block as usize) + block as usize);
            }
            at.push(one);
        }
        let mut places = Vec::new();
        for &(from, len) in memory {
            let first = from.next_multiple_of(64);
            let mut p = first;
            while p + 3 * piece <= from + len {
                places.push(p);
                p += 3 * piece;
            }
        }
        if places.len() < n_expert {
            return Err(String::from("not enough memory for the model's experts"));
        }
        let n = places.len();
        Ok(Cache { read, block, at, n_expert, piece, places, owner: vec![NONE; n], slot: vec![NONE; n_layer * n_expert], used: vec![0; n], clock: 0, hits: 0, misses: 0 })
    }

    pub fn places(&self) -> usize {
        self.places.len()
    }
}

impl<R: FnMut(u64, *mut u8, usize) -> Result<(), String>> Experts for Cache<R> {
    fn get(&mut self, layer: usize, which: &[usize]) -> Result<Vec<[*const u8; 3]>, String> {
        self.clock += 1;
        let key = |e: usize| layer * self.n_expert + e;
        let mut missing = 0;
        for &e in which {
            let s = self.slot[key(e)];
            if s != NONE {
                self.used[s as usize] = self.clock;
            } else {
                missing += 1;
            }
        }
        self.hits += (which.len() - missing) as u64;
        self.misses += missing as u64;
        if missing > 0 {
            // the places unused for the longest, oldest last
            let mut old: Vec<u32> = (0..self.places.len() as u32).filter(|&s| self.used[s as usize] < self.clock).collect();
            if old.len() < missing {
                return Err(String::from("too many experts at once for the memory"));
            }
            old.sort_unstable_by_key(|&s| core::cmp::Reverse(self.used[s as usize]));
            for &e in which {
                if self.slot[key(e)] != NONE {
                    continue;
                }
                let s = old.pop().unwrap() as usize;
                if self.owner[s] != NONE {
                    self.slot[self.owner[s] as usize] = NONE;
                }
                self.owner[s] = NONE;
                for k in 0..3 {
                    let (t, len) = self.at[layer][k];
                    let off = t + (e * len) as u64;
                    let from = off & !(self.block - 1);
                    let n = ((off + len as u64).next_multiple_of(self.block) - from) as usize;
                    (self.read)(from, (self.places[s] + k * self.piece) as *mut u8, n)?;
                }
                self.owner[s] = key(e) as u32;
                self.slot[key(e)] = s as u32;
                self.used[s] = self.clock;
            }
        }
        Ok(which
            .iter()
            .map(|&e| {
                let s = self.slot[key(e)] as usize;
                core::array::from_fn(|k| {
                    let off = self.at[layer][k].0 + (e * self.at[layer][k].1) as u64;
                    (self.places[s] + k * self.piece + (off & (self.block - 1)) as usize) as *const u8
                })
            })
            .collect())
    }
    fn counts(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }
}

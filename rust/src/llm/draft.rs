// SPDX-License-Identifier: GPL-2.0-only
//! Guesses at what the model will write next, to be checked several at a
//! time (`Model::verify`): the weights are read from memory once however
//! many tokens are checked, and reading them is what takes the time.

use alloc::vec::Vec;

/// What followed the last time the text ended as it does now: up to `most`
/// tokens after the latest earlier place where the last `need` (or more,
/// up to 8) tokens of `text` stood. Code and edited text repeat themselves
/// a lot; where nothing repeats there is no guess.
pub fn lookup(text: &[u32], need: usize, most: usize) -> Vec<u32> {
    let n = text.len();
    if n <= need || most == 0 {
        return Vec::new();
    }
    let last = text[n - 1];
    let mut best = (0, 0); // length of the match, where it ends
    for end in (need..n).rev() {
        // text[end - 1] against the last token, and so on backwards
        if text[end - 1] != last {
            continue;
        }
        let mut len = 1;
        while len < 8 && len < end && text[end - 1 - len] == text[n - 1 - len] {
            len += 1;
        }
        if len > best.0 {
            best = (len, end);
            if len == 8 {
                break;
            }
        }
        if n - end > 16384 {
            break;
        }
    }
    if best.0 < need {
        return Vec::new();
    }
    text[best.1..n.min(best.1 + most)].to_vec()
}

use super::qwen4::{Model, Pool};
use super::sample::Sampler;
use alloc::string::String;

/// Writes with guesses: how long the guesses are now, and how they fared.
pub struct Writer {
    /// tokens guessed at a time (more after right guesses, fewer after wrong ones)
    most: usize,
    /// rounds to go without guessing, after guesses that were all wrong
    rest: usize,
    fails: usize,
    /// the share of guessed tokens that were right lately (0..1)
    rate: f32,
    pub guessed: usize,
    pub right: usize,
}

impl Writer {
    pub const MOST: usize = 8;

    pub fn new() -> Writer {
        Writer { most: 4, rest: 0, fails: 0, rate: 0.7, guessed: 0, right: 0 }
    }

    /// Feeds `next` (chosen, not yet fed), and with it a guess at what
    /// follows if there is one. `seen` is all the model has been fed and
    /// `written` what it wrote of that; both get the tokens kept. Returns
    /// the token chosen after them (not yet fed). The result is the same
    /// as feeding and choosing one token at a time. A token `stop` is true
    /// for is never fed, and at most `room` tokens are.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        m: &mut Model,
        sampler: &mut Sampler,
        seen: &mut Vec<u32>,
        written: &mut Vec<u32>,
        next: u32,
        room: usize,
        stop: &dyn Fn(u32) -> bool,
        ple_row: &mut dyn FnMut(u64, &mut [u8]),
        pool: &dyn Pool,
    ) -> Result<u32, String> {
        seen.push(next);
        written.push(next);
        let guess = if self.rest > 0 || room <= 1 {
            self.rest = self.rest.saturating_sub(1);
            Vec::new()
        } else {
            super::draft::lookup(seen, 3, self.most.min(room - 1))
        };
        if guess.is_empty() {
            m.feed(&[next], ple_row, true, pool)?;
            return Ok(sampler.next(&m.logits, written));
        }
        let mut batch = Vec::with_capacity(guess.len() + 1);
        batch.push(next);
        batch.extend_from_slice(&guess);
        m.verify(&batch, ple_row, pool)?;
        let mut kept = 0;
        let mut choice = sampler.next(m.logits_at(0), written);
        while kept < guess.len() && choice == guess[kept] && !stop(choice) {
            seen.push(choice);
            written.push(choice);
            kept += 1;
            choice = sampler.next(m.logits_at(kept), written);
        }
        m.accept(1 + kept, pool);
        self.guessed += guess.len();
        self.right += kept;
        // a wrong guess costs about as much as a right one saves: where
        // fewer than half are right (new code, not repeated text), stop
        // for a while, then try again
        self.rate = 0.8 * self.rate + 0.2 * kept as f32 / guess.len() as f32;
        if self.rate < 0.5 {
            self.rest = 48;
            self.rate = 0.55;
            self.most = 2;
            return Ok(choice);
        }
        if kept == guess.len() {
            self.most = (self.most * 2).min(Self::MOST);
            self.fails = 0;
        } else if kept == 0 {
            self.most = (self.most / 2).max(2);
            self.fails += 1;
            self.rest = (self.fails * 2).min(8);
        } else {
            self.most = (kept + 1).clamp(2, Self::MOST);
            self.fails = 0;
        }
        Ok(choice)
    }
}

// SPDX-License-Identifier: GPL-2.0-only
//! Guesses at what the model will write next, to be checked several at a
//! time (`Model::verify`): the weights are read from memory once however
//! many tokens are checked, and reading them is what takes the time.

use alloc::vec::Vec;

/// What followed the last time the text ended as it does now: up to `most`
/// tokens after the latest earlier place where the last `need` (or more,
/// up to `cap`) tokens of `text` stood, and how many tokens matched there.
/// Code and edited text repeat themselves a lot; where nothing repeats
/// there is no guess.
pub fn lookup(text: &[u32], need: usize, most: usize, cap: usize) -> (Vec<u32>, usize) {
    let n = text.len();
    if n <= need || most == 0 {
        return (Vec::new(), 0);
    }
    let last = text[n - 1];
    let mut best = (0, 0); // length of the match, where it ends
    for end in (need..n).rev() {
        // text[end - 1] against the last token, and so on backwards
        if text[end - 1] != last {
            continue;
        }
        let mut len = 1;
        while len < cap && len < end && text[end - 1 - len] == text[n - 1 - len] {
            len += 1;
        }
        if len > best.0 {
            best = (len, end);
            if len == cap {
                break;
            }
        }
        if n - end > 16384 {
            break;
        }
    }
    if best.0 < need {
        return (Vec::new(), 0);
    }
    (text[best.1..n.min(best.1 + most)].to_vec(), best.0)
}

use super::qwen4::{Model, Pool};
use super::sample::Sampler;
use alloc::string::String;

/// What checking one guessed token costs, in single tokens' time (on the
/// phone a token in a batch takes a little under half of one alone).
const COST: f32 = 0.46;
/// Matches are told apart by their length, up to this.
const LENGTHS: usize = 12;

/// Writes with guesses: how matches of each length have fared so far
/// decides how many tokens are guessed after one.
pub struct Writer {
    /// by the length of the match: guessed tokens that were looked at,
    /// and those of them that were right
    fared: [(f32, f32); LENGTHS + 1],
    /// the last guess was right to its end (a copy goes on), this long
    run: usize,
    pub guessed: usize,
    pub right: usize,
}

impl Writer {
    pub const MOST: usize = 16;

    pub fn new() -> Writer {
        // to start with: half right after a short match, all after a long one
        Writer { fared: core::array::from_fn(|b| (2.0, if b >= 4 { 2.0 } else { 1.0 })), run: 0, guessed: 0, right: 0 }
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
        let (mut guess, matched) = if room <= 1 { (Vec::new(), 0) } else { super::draft::lookup(seen, 2, Self::MOST.min(room - 1), 24) };
        let b = matched.min(LENGTHS);
        if !guess.is_empty() {
            // the chance that a guessed token is right, and with it the
            // length that is expected to save the most
            let (tried, right) = self.fared[b];
            let p = if self.run >= 2 { (right / tried).max(0.8) } else { right / tried };
            let (mut q, mut gain, mut best, mut len) = (1.0f32, 0.0f32, 0.0f32, 0);
            for l in 1..=guess.len() {
                q *= p;
                gain += q - COST;
                if gain > best {
                    (best, len) = (gain, l);
                }
            }
            guess.truncate(len);
        }
        if guess.is_empty() {
            self.run = 0;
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
        let f = &mut self.fared[b];
        *f = (f.0 + (kept + 1).min(guess.len()) as f32, f.1 + kept as f32);
        self.run = if kept == guess.len() { kept } else { 0 };
        Ok(choice)
    }
}

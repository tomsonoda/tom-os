// SPDX-License-Identifier: GPL-2.0-only
//! Choosing the next token from the model's scores: the likeliest one, or
//! one drawn from the few likeliest, with tokens written lately made less
//! likely (small models repeat themselves without that).

use super::math::exp;
use alloc::vec::Vec;

/// How to choose. `temperature` 0 takes the likeliest token.
#[derive(Clone, Copy, Debug)]
pub struct Sampling {
    pub temperature: f32,
    /// only among this many of the likeliest
    pub top_k: usize,
    /// and of those, the likeliest that together have this probability
    pub top_p: f32,
    /// taken from the score of each token seen in the last `window`
    pub presence: f32,
    /// the score of each token seen in the last `window` divided by this
    /// (multiplied, if negative)
    pub repeat: f32,
    pub window: usize,
}

impl Sampling {
    pub const GREEDY: Sampling = Sampling { temperature: 0.0, top_k: 1, top_p: 1.0, presence: 0.0, repeat: 1.0, window: 0 };
}

pub struct Sampler {
    pub how: Sampling,
    /// While the model thinks (until this token, the end of its thoughts,
    /// has been written): this temperature in place of `how`'s. Thoughts
    /// may wander more than the answer.
    pub thinking: Option<(f32, u32)>,
    thought: bool,
    state: u64,
}

/// If the end of `written` is the same few tokens over and over (a model
/// that takes the likeliest token each time can fall into writing one line
/// without end, for example blank rows of a map): the token that would
/// continue the circle. The same up to 64 tokens must have come round for
/// at least 160 tokens and 8 times: lists of equal lines in a program are
/// shorter than that.
pub fn circling(written: &[u32]) -> Option<u32> {
    let n = written.len();
    (1..=64usize).find_map(|p| {
        let span = (8 * p).max(160);
        if n < span + p {
            return None;
        }
        (n - span..n).all(|i| written[i] == written[i - p]).then(|| written[n - p])
    })
}

impl Sampler {
    pub fn new(how: Sampling, seed: u64) -> Sampler {
        Sampler { how, thinking: None, thought: false, state: seed | 1 }
    }

    /// 0..1, by xorshift
    fn random(&mut self) -> f32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }

    /// The next token, given the scores and the tokens written so far.
    pub fn next(&mut self, logits: &[f32], written: &[u32]) -> u32 {
        let mut how = self.how;
        if let Some((temperature, end)) = self.thinking {
            self.thought = self.thought || written.last() == Some(&end) || written.contains(&end);
            if !self.thought {
                how.temperature = temperature;
                how.top_k = how.top_k.max(20);
            }
        }
        let recent = &written[written.len().saturating_sub(how.window)..];
        let penalized = how.presence != 0.0 || how.repeat != 1.0;
        // a text that has gone round in a circle is not continued the
        // same way once more
        let again = circling(written);
        let score = |i: usize| -> f32 {
            if again == Some(i as u32) {
                return f32::NEG_INFINITY;
            }
            let l = logits[i];
            if penalized && recent.contains(&(i as u32)) {
                (if l > 0.0 { l / how.repeat } else { l * how.repeat }) - how.presence
            } else {
                l
            }
        };
        // the top_k best, best first; only tokens near the best need the
        // (slower) penalty check
        let k = how.top_k.clamp(1, 64);
        let mut best: Vec<(f32, u32)> = Vec::with_capacity(k + 1);
        let mut floor = f32::NEG_INFINITY;
        for (i, &l) in logits.iter().enumerate() {
            if l <= floor {
                continue;
            }
            let s = score(i);
            if s <= floor {
                continue;
            }
            let at = best.partition_point(|b| b.0 >= s);
            best.insert(at, (s, i as u32));
            if best.len() > k {
                best.pop();
                floor = best[k - 1].0;
            }
        }
        if how.temperature <= 0.0 || best.len() == 1 {
            return best[0].1;
        }
        let top = best[0].0;
        let mut p: Vec<f32> = best.iter().map(|b| exp((b.0 - top) / how.temperature)).collect();
        let total: f32 = p.iter().sum();
        // keep the likeliest that together reach top_p
        let mut kept = 0;
        let mut sum = 0.0;
        while kept < p.len() {
            sum += p[kept];
            kept += 1;
            if sum >= how.top_p * total {
                break;
            }
        }
        p.truncate(kept);
        let mut r = self.random() * sum;
        for (i, &q) in p.iter().enumerate() {
            r -= q;
            if r <= 0.0 {
                return best[i].1;
            }
        }
        best[kept - 1].1
    }
}

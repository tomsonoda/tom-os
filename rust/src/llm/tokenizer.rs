// SPDX-License-Identifier: GPL-2.0-only
//! Text to tokens and back: byte-level BPE as GPT-2 has it, with the
//! splitting rule of Qwen 3.5/4 ported from llama.cpp
//! (unicode_regex_split_custom_qwen35), so the same text gives the same
//! token numbers. Special tokens (<|im_start|> and such) written in the
//! text become their own token.

use super::gguf::{Header, Value};
use super::unicode::{RANGES, WHITESPACE};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub struct Tokenizer {
    /// each token's bytes (special tokens: their text)
    bytes: Vec<Vec<u8>>,
    /// token numbers sorted by their bytes, for looking them up
    sorted: Vec<u32>,
    /// (left << 32 | right) -> (rank, merged), sorted by the key
    merges: Vec<(u64, u32, u32)>,
    /// special tokens, longest first
    special: Vec<u32>,
    is_special: Vec<bool>,
    byte_token: [u32; 256],
    pub eos: u32,
}

/// GPT-2 writes each byte as a printable character; this undoes that.
fn unicode_to_byte(c: char) -> Option<u8> {
    let c = c as u32;
    let direct = |b: u32| (0x21..=0x7e).contains(&b) || (0xa1..=0xac).contains(&b) || (0xae..=0xff).contains(&b);
    if direct(c) {
        return Some(c as u8);
    }
    // the other bytes are numbered from 256 in order
    if c < 256 {
        return None;
    }
    let mut n = 256;
    for b in 0..256u32 {
        if !direct(b) {
            if n == c {
                return Some(b as u8);
            }
            n += 1;
        }
    }
    None
}

fn decode_piece(s: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(s);
    let mut out = Vec::with_capacity(s.len());
    for ch in text.chars() {
        match unicode_to_byte(ch) {
            Some(b) => out.push(b),
            None => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out
}

impl Tokenizer {
    pub fn new(h: &Header) -> Result<Tokenizer, &'static str> {
        let tokens = match h.get("tokenizer.ggml.tokens") {
            Some(Value::Strs(v)) => v,
            _ => return Err("the model has no token list"),
        };
        let types: &[i64] = h.get("tokenizer.ggml.token_type").and_then(|v| v.ints()).unwrap_or(&[]);
        let mut bytes = Vec::with_capacity(tokens.len());
        let mut special = Vec::new();
        for (i, t) in tokens.iter().enumerate() {
            let ty = types.get(i).copied().unwrap_or(1);
            if ty == 3 || ty == 4 {
                special.push(i as u32);
                bytes.push(t.clone());
            } else {
                bytes.push(decode_piece(t));
            }
        }
        let mut sorted: Vec<u32> = (0..bytes.len() as u32).collect();
        let mut is_special = vec![false; bytes.len()];
        special.iter().for_each(|&i| is_special[i as usize] = true);
        sorted.sort_by(|&a, &b| bytes[a as usize].cmp(&bytes[b as usize]).then(a.cmp(&b)));
        special.sort_by(|&a, &b| bytes[b as usize].len().cmp(&bytes[a as usize].len()));
        let mut t = Tokenizer { bytes, sorted, merges: Vec::new(), special, is_special, byte_token: [u32::MAX; 256], eos: 0 };
        for b in 0..256 {
            if let Some(id) = t.find(&[b as u8]) {
                t.byte_token[b] = id;
            }
        }
        if let Some(Value::Strs(m)) = h.get("tokenizer.ggml.merges") {
            let mut merges = Vec::with_capacity(m.len());
            for (rank, line) in m.iter().enumerate() {
                let Some(sp) = line.iter().position(|&c| c == b' ') else { continue };
                let (a, b) = (decode_piece(&line[..sp]), decode_piece(&line[sp + 1..]));
                let mut ab = a.clone();
                ab.extend_from_slice(&b);
                if let (Some(x), Some(y), Some(z)) = (t.find(&a), t.find(&b), t.find(&ab)) {
                    merges.push(((x as u64) << 32 | y as u64, rank as u32, z));
                }
            }
            merges.sort_by_key(|m| m.0);
            merges.dedup_by_key(|m| m.0);
            t.merges = merges;
        }
        t.eos = h.get("tokenizer.ggml.eos_token_id").and_then(|v| v.int()).unwrap_or(0) as u32;
        Ok(t)
    }

    /// The (normal) token whose bytes are exactly `s`.
    pub fn find(&self, s: &[u8]) -> Option<u32> {
        let i = self.sorted.binary_search_by(|&id| self.bytes[id as usize].as_slice().cmp(s)).ok()?;
        // prefer an ordinary token over a special one with the same text
        let mut j = i;
        while j > 0 && self.bytes[self.sorted[j - 1] as usize] == s {
            j -= 1;
        }
        let first = self.sorted[j];
        let mut k = j;
        while k < self.sorted.len() && self.bytes[self.sorted[k] as usize] == s {
            if !self.is_special[self.sorted[k] as usize] {
                return Some(self.sorted[k]);
            }
            k += 1;
        }
        Some(first)
    }

    pub fn token_bytes(&self, t: u32) -> &[u8] {
        self.bytes.get(t as usize).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn is_special(&self, t: u32) -> bool {
        self.is_special.get(t as usize).copied().unwrap_or(false)
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Text to tokens; special tokens in the text are recognised.
    pub fn encode(&self, text: &[u8]) -> Vec<u32> {
        let mut out = Vec::new();
        let mut start = 0;
        let mut i = 0;
        while i < text.len() {
            if text[i] == b'<' {
                if let Some(&sp) = self.special.iter().find(|&&sp| text[i..].starts_with(&self.bytes[sp as usize])) {
                    self.encode_plain(&text[start..i], &mut out);
                    out.push(sp);
                    i += self.bytes[sp as usize].len();
                    start = i;
                    continue;
                }
            }
            i += 1;
        }
        self.encode_plain(&text[start..], &mut out);
        out
    }

    fn encode_plain(&self, text: &[u8], out: &mut Vec<u32>) {
        if text.is_empty() {
            return;
        }
        let s = String::from_utf8_lossy(text);
        let cpts: Vec<char> = s.chars().collect();
        let mut buf = [0u8; 4];
        for (a, b) in split(&cpts) {
            let mut word = Vec::new();
            for c in &cpts[a..b] {
                word.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            self.bpe(&word, out);
        }
    }

    fn bpe(&self, word: &[u8], out: &mut Vec<u32>) {
        if let Some(t) = self.find(word) {
            out.push(t);
            return;
        }
        // symbols: token numbers of the pieces so far
        let mut sym: Vec<u32> = word.iter().map(|&b| self.byte_token[b as usize]).collect();
        loop {
            let mut best: Option<(u32, usize, u32)> = None;
            for i in 0..sym.len().saturating_sub(1) {
                let key = (sym[i] as u64) << 32 | sym[i + 1] as u64;
                if let Ok(k) = self.merges.binary_search_by_key(&key, |m| m.0) {
                    let (_, rank, merged) = self.merges[k];
                    if best.is_none_or(|(r, _, _)| rank < r) {
                        best = Some((rank, i, merged));
                    }
                }
            }
            let Some((_, i, merged)) = best else { break };
            sym[i] = merged;
            sym.remove(i + 1);
        }
        out.extend(sym.into_iter().filter(|&t| t != u32::MAX));
    }

    /// Tokens to bytes (special tokens as their text).
    /// The tokens made of ASCII only.
    pub fn plain(&self) -> Vec<u32> {
        (0..self.bytes.len() as u32).filter(|&t| self.bytes[t as usize].is_ascii()).collect()
    }

    pub fn decode(&self, tokens: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        for &t in tokens {
            out.extend_from_slice(self.token_bytes(t));
        }
        out
    }
}

const NUMBER: u8 = 1;
const LETTER: u8 = 2;
const MARK: u8 = 4;
const SPACE: u8 = 8;
/// "in range": any code point inside the text has it
const ANY: u8 = 16;

fn flags(c: char) -> u8 {
    let c = c as u32;
    let i = RANGES.partition_point(|r| r.0 <= c);
    let mut f = if i > 0 { RANGES[i - 1].1 } else { 0 };
    if WHITESPACE.contains(&c) {
        f |= SPACE;
    }
    f | ANY
}

/// Splits the text into the words BPE works on, as llama.cpp's
/// unicode_regex_split_custom_qwen35 does; returns (start, end) indices.
fn split(c: &[char]) -> Vec<(usize, usize)> {
    let n = c.len();
    let get = |p: usize| if p < n { Some(c[p]) } else { None };
    let fl = |p: usize| if p < n { flags(c[p]) } else { 0 };
    let lower = |p: usize| get(p).map(|ch| ch.to_ascii_lowercase());
    let mut out = vec![];
    let mut prev = 0;
    let mut add = |end: usize, out: &mut Vec<(usize, usize)>| {
        if end > prev {
            out.push((prev, end));
        }
        let len = end - prev;
        prev = end;
        len
    };
    let mut pos = 0;
    while pos < n {
        let cpt = c[pos];
        let f = fl(pos);
        if cpt == '\'' && pos + 1 < n {
            let nx = lower(pos + 1);
            if matches!(nx, Some('s' | 't' | 'm' | 'd')) {
                pos += add(pos + 2, &mut out);
                continue;
            }
            if pos + 2 < n {
                let nn = lower(pos + 2);
                if matches!((nx, nn), (Some('r'), Some('e')) | (Some('v'), Some('e')) | (Some('l'), Some('l'))) {
                    pos += add(pos + 3, &mut out);
                    continue;
                }
            }
        }
        if !(cpt == '\r' || cpt == '\n' || f & NUMBER != 0) && (f & (LETTER | MARK) != 0 || fl(pos + 1) & (LETTER | MARK) != 0) {
            pos += 1;
            while fl(pos) & (LETTER | MARK) != 0 {
                pos += 1;
            }
            add(pos, &mut out);
            continue;
        }
        if f & NUMBER != 0 {
            pos += 1;
            add(pos, &mut out);
            continue;
        }
        let mut f2 = if cpt == ' ' { fl(pos + 1) } else { f };
        if f2 & (SPACE | LETTER | MARK | NUMBER) == 0 && f != 0 {
            if cpt == ' ' {
                pos += 1;
            }
            while f2 & (SPACE | LETTER | MARK | NUMBER) == 0 && f2 != 0 {
                pos += 1;
                f2 = fl(pos);
            }
            while matches!(get(pos), Some('\r' | '\n')) {
                pos += 1;
            }
            add(pos, &mut out);
            continue;
        }
        let mut ws = 0;
        let mut last_nl = 0;
        while fl(pos + ws) & SPACE != 0 {
            if matches!(get(pos + ws), Some('\r' | '\n')) {
                last_nl = pos + ws + 1;
            }
            ws += 1;
        }
        if last_nl > 0 {
            pos = last_nl;
            add(pos, &mut out);
            continue;
        }
        if ws > 1 && get(pos + ws).is_some() {
            pos += ws - 1;
            add(pos, &mut out);
            continue;
        }
        if ws > 0 {
            pos += ws;
            add(pos, &mut out);
            continue;
        }
        pos += 1;
        add(pos, &mut out);
    }
    out
}

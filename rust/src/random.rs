// SPDX-License-Identifier: GPL-2.0-only
//! Numbers nobody can guess, for keys.
//!
//! What may be unpredictable is mixed into a pool (by SHA-256), with an
//! estimate of how many bits nobody could know. Only a source made for it
//! counts: the CPU's random number instruction, the phone's random number
//! generator, the browser's, a virtual machine's entropy device. Timings
//! and what was kept from the last start are mixed in too, but not counted.
//! Keys are made only once 256 bits are counted; numbers that need not be
//! secret (such as a TCP sequence number) are given before that, too.
//!
//! The output is HMAC-SHA256 of a counter, keyed by the pool, after which
//! the pool changes, so that what was given cannot be found from what the
//! pool is later.

use crate::cipher::hmac;
use crate::sha256::sha256;

pub struct Pool {
    state: [u8; 32],
    counted: u32,
    given: u64,
}

pub const NEEDED: u32 = 256;

impl Pool {
    pub const fn new() -> Pool {
        Pool { state: [0; 32], counted: 0, given: 0 }
    }

    /// Mixes something in; `bits`: how much of it nobody could know.
    pub fn add(&mut self, data: &[u8], bits: u32) {
        let mut all = alloc::vec::Vec::with_capacity(64 + data.len());
        all.extend_from_slice(b"tom-os mix\0");
        all.extend_from_slice(&self.state);
        all.extend_from_slice(data);
        self.state = sha256(&all);
        self.counted = self.counted.saturating_add(bits).min(4096);
    }

    pub fn ready(&self) -> bool {
        self.counted >= NEEDED
    }

    /// Fills `out` from the pool (whether it is ready or not).
    pub fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(32) {
            self.given += 1;
            let block = hmac(&self.state, &[b"out", &self.given.to_le_bytes()]);
            chunk.copy_from_slice(&block[..chunk.len()]);
        }
        self.given += 1;
        self.state = hmac(&self.state, &[b"next", &self.given.to_le_bytes()]);
    }
}

#[cfg(not(test))]
mod kernel {
    use super::{NEEDED, Pool};
    use crate::arch::cpu;
    use crate::rt::KCell;

    static POOL: KCell<Pool> = KCell::new(Pool::new());
    /// Where counted bits came from, for /info.
    static SOURCE: KCell<Option<&'static str>> = KCell::new(None);

    const SEED: &str = "seed";

    /// Asks the machine's sources until the pool is ready (or they have
    /// nothing).
    fn gather() -> bool {
        for _ in 0..16 {
            if POOL.with(|p| p.ready()) {
                return true;
            }
            let mut buf = [0u8; 64];
            let (n, name) = crate::arch::random(&mut buf);
            let n = if n > 0 {
                SOURCE.with(|s| *s = Some(name));
                n
            } else {
                let v = crate::virtio_rng::read();
                buf[..v.len()].copy_from_slice(&v);
                if !v.is_empty() {
                    SOURCE.with(|s| *s = Some("the virtual machine's entropy device"));
                }
                v.len()
            };
            if n == 0 {
                return false;
            }
            POOL.with(|p| p.add(&buf[..n], 8 * n as u32));
        }
        POOL.with(|p| p.ready())
    }

    /// At start, after what is kept has been read.
    pub fn init() {
        POOL.with(|p| p.add(&cpu::entropy().to_le_bytes(), 0));
        if let Some(seed) = crate::store::setting(SEED) {
            POOL.with(|p| p.add(&seed, 0));
        }
        if gather() {
            save_seed();
        }
    }

    /// What the next start mixes in (not counted: the storage may be read
    /// by others, or copied).
    fn save_seed() {
        if crate::store::setting(SEED).is_some() || crate::store::kept() {
            let mut seed = [0u8; 32];
            POOL.with(|p| p.fill(&mut seed));
            crate::store::set(SEED, Some(&seed));
        }
    }

    /// N bytes for a key; None if this machine has no source of them.
    pub fn secret<const N: usize>() -> Option<[u8; N]> {
        if !gather() {
            return None;
        }
        let mut out = [0u8; N];
        POOL.with(|p| {
            p.add(&cpu::entropy().to_le_bytes(), 0);
            p.fill(&mut out)
        });
        Some(out)
    }

    /// A number that is hard to guess, but given even before the pool is
    /// ready.
    pub fn u64() -> u64 {
        let _ = gather();
        let mut out = [0u8; 8];
        POOL.with(|p| {
            p.add(&cpu::entropy().to_le_bytes(), 0);
            p.fill(&mut out)
        });
        u64::from_le_bytes(out)
    }

    /// Something that happened at a time nobody could know exactly (a key
    /// pressed, a packet received). Not counted.
    pub fn event(what: u64) {
        let _ = POOL.try_with(|p| p.add(&[what.to_le_bytes(), cpu::entropy().to_le_bytes()].concat(), 0));
    }

    /// For /info.
    pub fn describe() -> alloc::string::String {
        match SOURCE.with(|s| *s) {
            Some(name) if POOL.with(|p| p.ready()) => alloc::format!("from {name}"),
            _ => alloc::format!("none (no source of at least {NEEDED} bits): keys cannot be made"),
        }
    }
}

#[cfg(not(test))]
pub use kernel::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting() {
        let mut p = Pool::new();
        assert!(!p.ready());
        p.add(b"timing", 0);
        p.add(&[1; 16], 128);
        assert!(!p.ready());
        p.add(&[2; 16], 128);
        assert!(p.ready());
    }

    #[test]
    fn output_moves_on() {
        let mut p = Pool::new();
        p.add(&[3; 32], 256);
        let (mut a, mut b) = ([0u8; 40], [0u8; 40]);
        p.fill(&mut a);
        p.fill(&mut b);
        assert_ne!(a, b);
        assert_ne!(a[..32], a[8..]);
        // the same input gives the same output (it is all in the pool)
        let mut q = Pool::new();
        q.add(&[3; 32], 256);
        let mut c = [0u8; 40];
        q.fill(&mut c);
        assert_eq!(a, c);
        // and another input another
        let mut r = Pool::new();
        r.add(&[4; 32], 256);
        r.fill(&mut c);
        assert_ne!(a, c);
    }
}

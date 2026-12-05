// SPDX-License-Identifier: GPL-2.0-only
//! SHA-3 and SHAKE (FIPS 202), for ML-KEM.

const ROUND: [u64; 24] = [
    0x0000000000000001, 0x0000000000008082, 0x800000000000808a, 0x8000000080008000,
    0x000000000000808b, 0x0000000080000001, 0x8000000080008081, 0x8000000000008009,
    0x000000000000008a, 0x0000000000000088, 0x0000000080008009, 0x000000008000000a,
    0x000000008000808b, 0x800000000000008b, 0x8000000000008089, 0x8000000000008003,
    0x8000000000008002, 0x8000000000000080, 0x000000000000800a, 0x800000008000000a,
    0x8000000080008081, 0x8000000000008080, 0x0000000080000001, 0x8000000080008008,
];

const ROTATE: [u32; 25] = [0, 1, 62, 28, 27, 36, 44, 6, 55, 20, 3, 10, 43, 25, 39, 41, 45, 15, 21, 8, 18, 2, 61, 56, 14];

fn permute(a: &mut [u64; 25]) {
    for rc in ROUND {
        // theta
        let mut c = [0u64; 5];
        for x in 0..5 {
            c[x] = a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20];
        }
        for x in 0..5 {
            let d = c[(x + 4) % 5] ^ c[(x + 1) % 5].rotate_left(1);
            for y in 0..5 {
                a[x + 5 * y] ^= d;
            }
        }
        // rho and pi
        let mut b = [0u64; 25];
        for x in 0..5 {
            for y in 0..5 {
                b[y + 5 * ((2 * x + 3 * y) % 5)] = a[x + 5 * y].rotate_left(ROTATE[x + 5 * y]);
            }
        }
        // chi
        for y in 0..5 {
            for x in 0..5 {
                a[x + 5 * y] = b[x + 5 * y] ^ (!b[(x + 1) % 5 + 5 * y] & b[(x + 2) % 5 + 5 * y]);
            }
        }
        // iota
        a[0] ^= rc;
    }
}

/// A sponge: absorb everything, then squeeze as much as wanted.
#[derive(Clone)]
pub struct Sponge {
    state: [u64; 25],
    /// bytes per block
    rate: usize,
    /// where in the block the next byte goes (absorbing) or comes from
    at: usize,
    /// the padding's first byte (0x06 for SHA-3, 0x1F for SHAKE)
    pad: u8,
    squeezing: bool,
}

impl Sponge {
    fn new(rate: usize, pad: u8) -> Sponge {
        Sponge { state: [0; 25], rate, at: 0, pad, squeezing: false }
    }

    pub fn shake128() -> Sponge {
        Sponge::new(168, 0x1F)
    }

    pub fn shake256() -> Sponge {
        Sponge::new(136, 0x1F)
    }

    fn xor_byte(&mut self, i: usize, b: u8) {
        self.state[i / 8] ^= (b as u64) << (8 * (i % 8));
    }

    pub fn absorb(&mut self, data: &[u8]) -> &mut Sponge {
        debug_assert!(!self.squeezing);
        for &b in data {
            self.xor_byte(self.at, b);
            self.at += 1;
            if self.at == self.rate {
                permute(&mut self.state);
                self.at = 0;
            }
        }
        self
    }

    pub fn squeeze(&mut self, out: &mut [u8]) {
        if !self.squeezing {
            self.xor_byte(self.at, self.pad);
            self.xor_byte(self.rate - 1, 0x80);
            permute(&mut self.state);
            self.at = 0;
            self.squeezing = true;
        }
        for o in out {
            if self.at == self.rate {
                permute(&mut self.state);
                self.at = 0;
            }
            *o = (self.state[self.at / 8] >> (8 * (self.at % 8))) as u8;
            self.at += 1;
        }
    }
}

fn hash<const N: usize>(parts: &[&[u8]]) -> [u8; N] {
    let mut s = Sponge::new(200 - 2 * N, 0x06);
    for p in parts {
        s.absorb(p);
    }
    let mut out = [0u8; N];
    s.squeeze(&mut out);
    out
}

pub fn sha3_256(parts: &[&[u8]]) -> [u8; 32] {
    hash(parts)
}

pub fn sha3_512(parts: &[&[u8]]) -> [u8; 64] {
    hash(parts)
}

pub fn shake256<const N: usize>(parts: &[&[u8]]) -> [u8; N] {
    let mut s = Sponge::shake256();
    for p in parts {
        s.absorb(p);
    }
    let mut out = [0u8; N];
    s.squeeze(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn known_answers() {
        // FIPS 202 examples (as printed by Python's hashlib)
        assert_eq!(hex(&sha3_256(&[])), "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a");
        assert_eq!(hex(&sha3_256(&[b"ab", b"c"])), "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532");
        assert_eq!(
            hex(&sha3_512(&[b"abc"])),
            "b751850b1a57168a5693cd924b6b096e08f621827444f70d884f5d0240d2712e10e116e9192af3c91a7ec57647e3934057340b4cf408d5a56592f8274eec53f0"
        );
        assert_eq!(hex(&shake256::<32>(&[])), "46b9dd2b0ba88d13233b3feb743eeb243fcd52ea62b81b82b50c27646ed5762f");
        let mut s = Sponge::shake128();
        s.absorb(b"");
        let mut out = [0u8; 32];
        s.squeeze(&mut out[..7]);
        s.squeeze(&mut out[7..]);
        assert_eq!(hex(&out), "7f9c2ba4e88f827d616045507605853ed73b8093f6efbc88eb1a6eacfa66ef26");
        // more than one block in and out
        let long = [0x61u8; 1000];
        assert_eq!(hex(&sha3_256(&[&long[..500], &long[500..]])), "8f3934e6f7a15698fe0f396b95d8c4440929a8fa6eae140171c068b4549fbf81");
        let mut s = Sponge::shake128();
        s.absorb(&long);
        let mut out = [0u8; 400];
        s.squeeze(&mut out);
        assert_eq!(hex(&out[368..]), "0f0d5a97f11122c637adcb6c16c333c2e0ec56f4f42c95e213be6b8028eb5f31");
    }
}

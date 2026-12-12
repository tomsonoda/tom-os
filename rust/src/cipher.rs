// SPDX-License-Identifier: GPL-2.0-only
//! Keeping what is sent secret and unchanged: ChaCha20 (RFC 8439) for
//! secrecy, HMAC-SHA256 (RFC 2104) to find changes, HKDF (RFC 5869) to make
//! keys.

use alloc::vec::Vec;

use crate::sha256::sha256;

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let mut s = [0u32; 16];
    s[..4].copy_from_slice(&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574]);
    for i in 0..8 {
        s[4 + i] = word(&key[i * 4..]);
    }
    s[12] = counter;
    for i in 0..3 {
        s[13 + i] = word(&nonce[i * 4..]);
    }
    let mut w = s;
    for _ in 0..10 {
        quarter(&mut w, 0, 4, 8, 12);
        quarter(&mut w, 1, 5, 9, 13);
        quarter(&mut w, 2, 6, 10, 14);
        quarter(&mut w, 3, 7, 11, 15);
        quarter(&mut w, 0, 5, 10, 15);
        quarter(&mut w, 1, 6, 11, 12);
        quarter(&mut w, 2, 7, 8, 13);
        quarter(&mut w, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&w[i].wrapping_add(s[i]).to_le_bytes());
    }
    out
}

/// Encrypts or decrypts (the same thing) in place; the first block is
/// number `counter`.
pub fn chacha20(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    for (i, chunk) in data.chunks_mut(64).enumerate() {
        let k = block(key, counter.wrapping_add(i as u32), nonce);
        chunk.iter_mut().zip(k).for_each(|(d, k)| *d ^= k);
    }
}

pub fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    parts.iter().for_each(|p| inner.extend_from_slice(p));
    let mut outer: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&sha256(&inner));
    sha256(&outer)
}

/// HKDF-SHA256 with one block of output, which is all that is needed here.
pub fn hkdf(salt: &[u8], secret: &[u8], info: &[u8]) -> [u8; 32] {
    let prk = hmac(salt, &[secret]);
    hmac(&prk, &[info, &[1]])
}

/// Whether two byte strings are the same, taking as long either way.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

pub const TAG: usize = 16;

/// Keys for one direction of one conversation.
#[derive(Clone)]
pub struct Keys {
    secret: [u8; 32],
    check: [u8; 32],
}

impl Keys {
    /// From a shared secret; `what` tells uses apart.
    pub fn new(shared: &[u8; 32], salt: &[u8], what: &[u8]) -> Keys {
        Keys {
            secret: hkdf(salt, shared, &[b"tom-os secret ", what].concat()),
            check: hkdf(salt, shared, &[b"tom-os check ", what].concat()),
        }
    }

    /// Encrypts, and adds a tag that covers the nonce, what goes with it
    /// unencrypted (`with`), and the encrypted bytes. A nonce must never be
    /// used twice with the same keys for different contents.
    pub fn seal(&self, nonce: &[u8; 12], with: &[u8], plain: &[u8]) -> Vec<u8> {
        let mut out = plain.to_vec();
        chacha20(&self.secret, 1, nonce, &mut out);
        let tag = hmac(&self.check, &[nonce, &(with.len() as u32).to_le_bytes(), with, &out]);
        out.extend_from_slice(&tag[..TAG]);
        out
    }

    /// What was sealed, if nothing has been changed.
    pub fn open(&self, nonce: &[u8; 12], with: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        let (body, tag) = sealed.split_at_checked(sealed.len().checked_sub(TAG)?)?;
        let want = hmac(&self.check, &[nonce, &(with.len() as u32).to_le_bytes(), with, body]);
        if !same(&want[..TAG], tag) {
            return None;
        }
        let mut out = body.to_vec();
        chacha20(&self.secret, 1, nonce, &mut out);
        Some(out)
    }
}

// ------------------------------------------------- ChaCha20-Poly1305 (TLS)

/// Poly1305 (RFC 8439 section 2.5), in five limbs of 26 bits.
pub fn poly1305(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 16] {
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let r = [
        word(&key[0..]) & 0x3ff_ffff,
        word(&key[3..]) >> 2 & 0x3ff_ff03,
        word(&key[6..]) >> 4 & 0x3ff_c0ff,
        word(&key[9..]) >> 6 & 0x3f0_3fff,
        word(&key[12..]) >> 8 & 0x00f_ffff,
    ];
    let s = [r[1] * 5, r[2] * 5, r[3] * 5, r[4] * 5];
    let mut h = [0u32; 5];
    let mut block = |m: &[u8]| {
        let mut b = [0u8; 17];
        b[..m.len()].copy_from_slice(m);
        b[m.len()] = 1;
        h[0] += word(&b[0..]) & 0x3ff_ffff;
        h[1] += word(&b[3..]) >> 2 & 0x3ff_ffff;
        h[2] += word(&b[6..]) >> 4 & 0x3ff_ffff;
        h[3] += word(&b[9..]) >> 6 & 0x3ff_ffff;
        h[4] += word(&b[12..]) >> 8 | (b[16] as u32) << 24;
        let m = |a: u32, b: u32| a as u64 * b as u64;
        let d = [
            m(h[0], r[0]) + m(h[1], s[3]) + m(h[2], s[2]) + m(h[3], s[1]) + m(h[4], s[0]),
            m(h[0], r[1]) + m(h[1], r[0]) + m(h[2], s[3]) + m(h[3], s[2]) + m(h[4], s[1]),
            m(h[0], r[2]) + m(h[1], r[1]) + m(h[2], r[0]) + m(h[3], s[3]) + m(h[4], s[2]),
            m(h[0], r[3]) + m(h[1], r[2]) + m(h[2], r[1]) + m(h[3], r[0]) + m(h[4], s[3]),
            m(h[0], r[4]) + m(h[1], r[3]) + m(h[2], r[2]) + m(h[3], r[1]) + m(h[4], r[0]),
        ];
        let mut c = 0u64;
        for i in 0..5 {
            let v = d[i] + c;
            h[i] = v as u32 & 0x3ff_ffff;
            c = v >> 26;
        }
        h[0] += c as u32 * 5;
        h[1] += h[0] >> 26;
        h[0] &= 0x3ff_ffff;
    };
    let mut rest: Vec<u8> = Vec::new();
    for p in parts {
        let mut p: &[u8] = p;
        if !rest.is_empty() {
            let take = (16 - rest.len()).min(p.len());
            rest.extend_from_slice(&p[..take]);
            p = &p[take..];
            if rest.len() < 16 {
                continue;
            }
            block(&rest);
            rest.clear();
        }
        let whole = p.len() / 16 * 16;
        p[..whole].chunks_exact(16).for_each(&mut block);
        rest.extend_from_slice(&p[whole..]);
    }
    if !rest.is_empty() {
        block(&rest);
    }
    // carry fully, then take h - p if it is not negative
    let mut c = h[1] >> 26;
    h[1] &= 0x3ff_ffff;
    for i in 2..5 {
        h[i] += c;
        c = h[i] >> 26;
        h[i] &= 0x3ff_ffff;
    }
    h[0] += c * 5;
    c = h[0] >> 26;
    h[0] &= 0x3ff_ffff;
    h[1] += c;
    let mut g = [0u32; 5];
    c = 5;
    for i in 0..4 {
        g[i] = h[i] + c;
        c = g[i] >> 26;
        g[i] &= 0x3ff_ffff;
    }
    g[4] = (h[4] + c).wrapping_sub(1 << 26);
    let keep_g = (g[4] >> 31).wrapping_sub(1); // all ones if g did not go below zero
    for i in 0..5 {
        h[i] = (h[i] & !keep_g) | (g[i] & keep_g);
    }
    let h0 = h[0] | h[1] << 26;
    let h1 = h[1] >> 6 | h[2] << 20;
    let h2 = h[2] >> 12 | h[3] << 14;
    let h3 = h[3] >> 18 | h[4] << 8;
    let mut f = 0u64;
    let mut out = [0u8; 16];
    for (i, h) in [h0, h1, h2, h3].into_iter().enumerate() {
        f = h as u64 + word(&key[16 + 4 * i..]) as u64 + (f >> 32);
        out[4 * i..4 * i + 4].copy_from_slice(&(f as u32).to_le_bytes());
    }
    out
}

fn aead_tag(key: &[u8; 32], nonce: &[u8; 12], with: &[u8], sealed: &[u8]) -> [u8; 16] {
    let mut otk = [0u8; 32];
    chacha20(key, 0, nonce, &mut otk);
    let pad = |n: usize| &[0u8; 15][..(16 - n % 16) % 16];
    let lengths = [(with.len() as u64).to_le_bytes(), (sealed.len() as u64).to_le_bytes()].concat();
    poly1305(&otk, &[with, pad(with.len()), sealed, pad(sealed.len()), &lengths])
}

/// ChaCha20-Poly1305 (RFC 8439): encrypts `plain` and appends the tag.
pub fn aead_seal(key: &[u8; 32], nonce: &[u8; 12], with: &[u8], plain: &[u8]) -> Vec<u8> {
    let mut out = plain.to_vec();
    chacha20(key, 1, nonce, &mut out);
    let tag = aead_tag(key, nonce, with, &out);
    out.extend_from_slice(&tag);
    out
}

/// What was sealed, if nothing has been changed.
pub fn aead_open(key: &[u8; 32], nonce: &[u8; 12], with: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (body, tag) = sealed.split_at_checked(sealed.len().checked_sub(16)?)?;
    if !same(&aead_tag(key, nonce, with, body), tag) {
        return None;
    }
    let mut out = body.to_vec();
    chacha20(key, 1, nonce, &mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poly1305_rfc8439() {
        // section 2.5.2
        let key = unhex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b");
        let tag = poly1305(&key.clone().try_into().unwrap(), &[b"Cryptographic Forum ", b"Research Group"]);
        assert_eq!(tag.to_vec(), unhex("a8061dc1305136c6c22b8baf0c0127a9"));
        // appendix A.3, vectors 1, 4 (the long text), and the edge cases 5 to 11
        let cases = [
            ("0000000000000000000000000000000000000000000000000000000000000000", "00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000", "00000000000000000000000000000000"),
            ("0200000000000000000000000000000000000000000000000000000000000000", "ffffffffffffffffffffffffffffffff", "03000000000000000000000000000000"),
            ("02000000000000000000000000000000ffffffffffffffffffffffffffffffff", "02000000000000000000000000000000", "03000000000000000000000000000000"),
            ("0100000000000000000000000000000000000000000000000000000000000000", "fffffffffffffffffffffffffffffffff0ffffffffffffffffffffffffffffff11000000000000000000000000000000", "05000000000000000000000000000000"),
            ("0100000000000000000000000000000000000000000000000000000000000000", "fffffffffffffffffffffffffffffffffbfefefefefefefefefefefefefefefe01010101010101010101010101010101", "00000000000000000000000000000000"),
            ("0200000000000000000000000000000000000000000000000000000000000000", "fdffffffffffffffffffffffffffffff", "faffffffffffffffffffffffffffffff"),
            ("0100000000000000040000000000000000000000000000000000000000000000", "e33594d7505e43b900000000000000003394d7505e4379cd01000000000000000000000000000000000000000000000001000000000000000000000000000000", "14000000000000005500000000000000"),
            ("0100000000000000040000000000000000000000000000000000000000000000", "e33594d7505e43b900000000000000003394d7505e4379cd010000000000000000000000000000000000000000000000", "13000000000000000000000000000000"),
        ];
        for (k, m, t) in cases {
            let key: [u8; 32] = unhex(k).try_into().unwrap();
            let m = unhex(m);
            assert_eq!(poly1305(&key, &[&m]).to_vec(), unhex(t), "{k} {t}");
            // the same in pieces of every size
            for cut in 0..m.len() {
                assert_eq!(poly1305(&key, &[&m[..cut], &m[cut..]]).to_vec(), unhex(t));
            }
        }
    }

    #[test]
    fn aead_rfc8439() {
        // section 2.8.2
        let key: [u8; 32] = unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f").try_into().unwrap();
        let nonce: [u8; 12] = unhex("070000004041424344454647").try_into().unwrap();
        let with = unhex("50515253c0c1c2c3c4c5c6c7");
        let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let sealed = aead_seal(&key, &nonce, &with, plain);
        assert_eq!(sealed[..16].to_vec(), unhex("d31a8d34648e60db7b86afbc53ef7ec2"));
        assert_eq!(sealed[sealed.len() - 16..].to_vec(), unhex("1ae10b594f09e26a7e902ecbd0600691"));
        assert_eq!(aead_open(&key, &nonce, &with, &sealed).unwrap(), plain);
        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 0x80;
            assert!(aead_open(&key, &nonce, &with, &bad).is_none());
        }
        assert!(aead_open(&key, &nonce, b"other", &sealed).is_none());
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    const VECTORS: &str = include_str!("../../tests/host/curve_vectors.txt");

    #[test]
    fn chacha20_as_openssl() {
        let mut n = 0;
        for line in VECTORS.lines().filter(|l| l.starts_with("chacha20 ")) {
            let f: Vec<&str> = line.split(' ').collect();
            let (key, counter, nonce) = (unhex(f[1]), f[2].parse().unwrap(), unhex(f[3]));
            let mut data = unhex(f[4]);
            chacha20(&key.try_into().unwrap(), counter, &nonce.try_into().unwrap(), &mut data);
            assert_eq!(data, unhex(f[5]), "{line}");
            n += 1;
        }
        assert!(n >= 5);
    }

    #[test]
    fn hmac_and_hkdf_as_python() {
        let mut n = 0;
        for line in VECTORS.lines() {
            let f: Vec<&str> = line.split(' ').collect();
            match f[0] {
                "hmac" => assert_eq!(hmac(&unhex(f[1]), &[&unhex(f[2])]).to_vec(), unhex(f[3]), "{line}"),
                "hkdf" => assert_eq!(hkdf(&unhex(f[1]), &unhex(f[2]), &unhex(f[3])).to_vec(), unhex(f[4]), "{line}"),
                _ => continue,
            }
            n += 1;
        }
        assert!(n >= 10);
    }

    #[test]
    fn sealed() {
        let keys = Keys::new(&[5; 32], b"salt", b"pieces");
        let nonce = [1; 12];
        let sealed = keys.seal(&nonce, b"at 0", b"an app");
        assert_eq!(sealed.len(), 6 + TAG);
        assert_ne!(&sealed[..6], b"an app");
        assert_eq!(keys.open(&nonce, b"at 0", &sealed).unwrap(), b"an app");
        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 4;
            assert!(keys.open(&nonce, b"at 0", &bad).is_none());
        }
        assert!(keys.open(&[2; 12], b"at 0", &sealed).is_none());
        assert!(keys.open(&nonce, b"at 1", &sealed).is_none());
        assert!(keys.open(&nonce, b"at 0", &sealed[..TAG - 1]).is_none());
        assert!(Keys::new(&[5; 32], b"salt", b"other").open(&nonce, b"at 0", &sealed).is_none());
        assert!(Keys::new(&[6; 32], b"salt", b"pieces").open(&nonce, b"at 0", &sealed).is_none());
    }
}

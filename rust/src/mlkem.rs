// SPDX-License-Identifier: GPL-2.0-only
//! ML-KEM-768 (FIPS 203): agreeing on a key that a quantum computer cannot
//! find from what was sent. Used in TLS together with X25519
//! (X25519MLKEM768), so that the connection stays secret if either holds.
//!
//! Written for being clear more than fast. The arithmetic divides only by
//! the constant q, which compilers turn into multiplications, so what
//! depends on a secret does not choose how long an operation takes; the
//! check in `decapsulate` compares without stopping early.

use alloc::vec::Vec;

use crate::keccak::{Sponge, sha3_256, sha3_512, shake256};

const N: usize = 256;
const Q: u32 = 3329;
const K: usize = 3;
const ETA: usize = 2;
const DU: u32 = 10;
const DV: u32 = 4;

pub const PUBLIC: usize = 384 * K + 32; // 1184
pub const SECRET: usize = 768 * K + 96; // 2400
pub const CIPHERTEXT: usize = 32 * (DU as usize * K + DV as usize); // 1088

type Poly = [u32; N];

/// 17^BitRev7(i) mod q
const ZETAS: [u32; 128] = {
    let mut z = [0u32; 128];
    let mut i = 0;
    while i < 128 {
        let mut r = 0;
        let mut b = 0;
        while b < 7 {
            r |= ((i >> b) & 1) << (6 - b);
            b += 1;
        }
        let mut v = 1u32;
        let mut e = 0;
        while e < r {
            v = v * 17 % Q;
            e += 1;
        }
        z[i] = v;
        i += 1;
    }
    z
};

/// 17^(2 BitRev7(i) + 1) mod q
const GAMMAS: [u32; 128] = {
    let mut g = [0u32; 128];
    let mut i = 0;
    while i < 128 {
        g[i] = ZETAS[i] * ZETAS[i] % Q * 17 % Q;
        i += 1;
    }
    g
};

fn ntt(f: &mut Poly) {
    let mut i = 1;
    let mut len = 128;
    while len >= 2 {
        for start in (0..N).step_by(2 * len) {
            let zeta = ZETAS[i];
            i += 1;
            for j in start..start + len {
                let t = zeta * f[j + len] % Q;
                f[j + len] = (f[j] + Q - t) % Q;
                f[j] = (f[j] + t) % Q;
            }
        }
        len /= 2;
    }
}

fn ntt_inverse(f: &mut Poly) {
    let mut i = 127;
    let mut len = 2;
    while len <= 128 {
        for start in (0..N).step_by(2 * len) {
            let zeta = ZETAS[i];
            i -= 1;
            for j in start..start + len {
                let t = f[j];
                f[j] = (t + f[j + len]) % Q;
                f[j + len] = zeta * ((f[j + len] + Q - t) % Q) % Q;
            }
        }
        len *= 2;
    }
    for x in f.iter_mut() {
        *x = *x * 3303 % Q;
    }
}

/// Adds f times g (both in the NTT domain) to `acc`.
fn multiply_add(acc: &mut Poly, f: &Poly, g: &Poly) {
    for i in 0..128 {
        let (a0, a1, b0, b1) = (f[2 * i], f[2 * i + 1], g[2 * i], g[2 * i + 1]);
        let c0 = (a0 * b0 + a1 * b1 % Q * GAMMAS[i]) % Q;
        let c1 = (a0 * b1 + a1 * b0) % Q;
        acc[2 * i] = (acc[2 * i] + c0) % Q;
        acc[2 * i + 1] = (acc[2 * i + 1] + c1) % Q;
    }
}

fn add(f: &mut Poly, g: &Poly) {
    for (a, b) in f.iter_mut().zip(g) {
        *a = (*a + b) % Q;
    }
}

/// An element of the matrix, from rho (Algorithm 7).
fn sample_ntt(rho: &[u8], j: u8, i: u8) -> Poly {
    let mut xof = Sponge::shake128();
    xof.absorb(rho).absorb(&[j, i]);
    let mut f = [0u32; N];
    let mut n = 0;
    let mut c = [0u8; 168];
    while n < N {
        xof.squeeze(&mut c);
        for t in c.chunks_exact(3) {
            let d1 = t[0] as u32 | (t[1] as u32 & 15) << 8;
            let d2 = (t[1] as u32) >> 4 | (t[2] as u32) << 4;
            for d in [d1, d2] {
                if d < Q && n < N {
                    f[n] = d;
                    n += 1;
                }
            }
        }
    }
    f
}

/// A small polynomial from 128 random bytes (Algorithm 8, eta = 2).
fn sample_cbd(seed: &[u8], nonce: u8) -> Poly {
    let b: [u8; 64 * ETA] = shake256(&[seed, &[nonce]]);
    let bit = |k: usize| (b[k / 8] >> (k % 8)) as u32 & 1;
    let mut f = [0u32; N];
    for (i, x) in f.iter_mut().enumerate() {
        let a = bit(4 * i) + bit(4 * i + 1);
        let c = bit(4 * i + 2) + bit(4 * i + 3);
        *x = (a + Q - c) % Q;
    }
    f
}

fn encode(f: &Poly, d: u32, out: &mut Vec<u8>) {
    let (mut acc, mut bits) = (0u64, 0);
    for &x in f {
        acc |= (x as u64) << bits;
        bits += d;
        while bits >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            bits -= 8;
        }
    }
}

fn decode(b: &[u8], d: u32) -> Poly {
    let mut f = [0u32; N];
    let (mut acc, mut bits, mut at) = (0u64, 0, 0);
    for x in f.iter_mut() {
        while bits < d {
            acc |= (b[at] as u64) << bits;
            at += 1;
            bits += 8;
        }
        *x = (acc & ((1 << d) - 1)) as u32;
        acc >>= d;
        bits -= d;
    }
    if d == 12 {
        f.iter_mut().for_each(|x| *x %= Q);
    }
    f
}

fn compress(f: &Poly, d: u32) -> Poly {
    f.map(|x| (((x << d) + Q / 2) / Q) & ((1 << d) - 1))
}

fn decompress(f: &Poly, d: u32) -> Poly {
    f.map(|y| (y * Q + (1 << (d - 1))) >> d)
}

/// The matrix A (in the NTT domain); `a[i][j]`.
fn matrix(rho: &[u8]) -> [[Poly; K]; K] {
    core::array::from_fn(|i| core::array::from_fn(|j| sample_ntt(rho, j as u8, i as u8)))
}

/// K-PKE.Encrypt (Algorithm 14).
fn encrypt(public: &[u8], m: &[u8; 32], r: &[u8; 32]) -> Vec<u8> {
    let t: [Poly; K] = core::array::from_fn(|i| decode(&public[384 * i..384 * (i + 1)], 12));
    let a = matrix(&public[384 * K..]);
    let mut y: [Poly; K] = core::array::from_fn(|i| sample_cbd(r, i as u8));
    let e1: [Poly; K] = core::array::from_fn(|i| sample_cbd(r, (K + i) as u8));
    let e2 = sample_cbd(r, 2 * K as u8);
    y.iter_mut().for_each(ntt);
    let mut out = Vec::with_capacity(CIPHERTEXT);
    for i in 0..K {
        let mut u = [0u32; N];
        for j in 0..K {
            multiply_add(&mut u, &a[j][i], &y[j]);
        }
        ntt_inverse(&mut u);
        add(&mut u, &e1[i]);
        encode(&compress(&u, DU), DU, &mut out);
    }
    let mut v = [0u32; N];
    for i in 0..K {
        multiply_add(&mut v, &t[i], &y[i]);
    }
    ntt_inverse(&mut v);
    add(&mut v, &e2);
    add(&mut v, &decompress(&decode(m, 1), 1));
    encode(&compress(&v, DV), DV, &mut out);
    out
}

/// A key pair from 64 random bytes (d and z; Algorithm 16): the public
/// key to send and the secret key to keep.
pub fn key_pair(seed: &[u8; 64]) -> (Vec<u8>, Vec<u8>) {
    let (d, z) = seed.split_at(32);
    let g = sha3_512(&[d, &[K as u8]]);
    let (rho, sigma) = g.split_at(32);
    let a = matrix(rho);
    let mut s: [Poly; K] = core::array::from_fn(|i| sample_cbd(sigma, i as u8));
    let mut e: [Poly; K] = core::array::from_fn(|i| sample_cbd(sigma, (K + i) as u8));
    s.iter_mut().for_each(ntt);
    e.iter_mut().for_each(ntt);
    let mut public = Vec::with_capacity(PUBLIC);
    for i in 0..K {
        let mut t = e[i];
        for j in 0..K {
            multiply_add(&mut t, &a[i][j], &s[j]);
        }
        encode(&t, 12, &mut public);
    }
    public.extend_from_slice(rho);
    let mut secret = Vec::with_capacity(SECRET);
    for p in &s {
        encode(p, 12, &mut secret);
    }
    secret.extend_from_slice(&public);
    secret.extend_from_slice(&sha3_256(&[&public]));
    secret.extend_from_slice(z);
    (public, secret)
}

/// A ciphertext for the public key and the key it carries, from 32 random
/// bytes (Algorithm 17). The other side's part; here for the tests.
#[allow(dead_code)]
pub fn encapsulate(public: &[u8], m: &[u8; 32]) -> Option<(Vec<u8>, [u8; 32])> {
    // the key must be made of numbers below q
    let mut again = Vec::new();
    for i in 0..K {
        encode(&decode(&public[384 * i..384 * (i + 1)], 12), 12, &mut again);
    }
    if public.len() != PUBLIC || again != public[..384 * K] {
        return None;
    }
    let g = sha3_512(&[m, &sha3_256(&[public])]);
    let (key, r) = g.split_at(32);
    Some((encrypt(public, m, r.try_into().unwrap()), key.try_into().unwrap()))
}

/// The key a ciphertext carries (Algorithm 18). A ciphertext that was
/// tampered with gives a key nobody else has, not an error.
pub fn decapsulate(secret: &[u8], c: &[u8]) -> Option<[u8; 32]> {
    if secret.len() != SECRET || c.len() != CIPHERTEXT {
        return None;
    }
    let s: [Poly; K] = core::array::from_fn(|i| decode(&secret[384 * i..384 * (i + 1)], 12));
    let public = &secret[384 * K..768 * K + 32];
    let h = &secret[768 * K + 32..768 * K + 64];
    let z = &secret[768 * K + 64..];
    // K-PKE.Decrypt
    let mut w = [0u32; N];
    let step = 32 * DU as usize;
    for i in 0..K {
        let mut u = decompress(&decode(&c[step * i..step * (i + 1)], DU), DU);
        ntt(&mut u);
        multiply_add(&mut w, &s[i], &u);
    }
    ntt_inverse(&mut w);
    let v = decompress(&decode(&c[step * K..], DV), DV);
    let w = v.iter().zip(&w).map(|(v, w)| (v + Q - w) % Q).collect::<Vec<_>>();
    let mut m = Vec::with_capacity(32);
    encode(&compress(&w.try_into().unwrap(), 1), 1, &mut m);
    let m: [u8; 32] = m.try_into().unwrap();

    let g = sha3_512(&[&m, h]);
    let (key, r) = g.split_at(32);
    let reject: [u8; 32] = shake256(&[z, c]);
    let again = encrypt(public, &m, r.try_into().unwrap());
    let differ = again.iter().zip(c).fold(0u8, |d, (a, b)| d | (a ^ b));
    // all ones if they differ, all zeros if not
    let pick = ((differ as u16 + 0xFF) >> 8) as u8 * 0xFF;
    Some(core::array::from_fn(|i| key[i] ^ (pick & (key[i] ^ reject[i]))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    const VECTORS: &str = include_str!("../../tests/host/mlkem_vectors.txt");

    /// Keys from seeds, ciphertexts and their keys, as OpenSSL makes them.
    #[test]
    fn as_openssl() {
        let mut n = 0;
        for line in VECTORS.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split(' ').collect();
            let (public, secret) = key_pair(&unhex(f[0]).try_into().unwrap());
            assert_eq!(public, unhex(f[1]));
            assert_eq!(secret, unhex(f[2]));
            assert_eq!(decapsulate(&secret, &unhex(f[3])).unwrap().to_vec(), unhex(f[4]));
            n += 1;
        }
        assert!(n >= 3);
    }

    #[test]
    fn round_trip_and_tampering() {
        let (public, secret) = key_pair(&[7; 64]);
        let (c, key) = encapsulate(&public, &[9; 32]).unwrap();
        assert_eq!(c.len(), CIPHERTEXT);
        assert_eq!(decapsulate(&secret, &c).unwrap(), key);
        let mut bad = c.clone();
        bad[100] ^= 1;
        let other = decapsulate(&secret, &bad).unwrap();
        assert_ne!(other, key);
        // the implicit rejection: J(z || c)
        assert_eq!(other, shake256::<32>(&[&secret[SECRET - 32..], &bad]));
        let mut wrong = public.clone();
        wrong[0] = 0xFF;
        wrong[1] |= 0x0F; // 4095, not below q
        assert!(encapsulate(&wrong, &[9; 32]).is_none());
    }
}

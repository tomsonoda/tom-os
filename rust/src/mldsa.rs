// SPDX-License-Identifier: GPL-2.0-only
//! ML-DSA-87 (FIPS 204): signatures that a quantum computer cannot forge.
//! The largest parameter set, the one CNSA 2.0 asks for. Apps are signed
//! with it together with Ed25519 (package.rs).
//!
//! Written for being clear more than fast. Signing divides only by the
//! constant q and checks bounds in ways that do not stop early on a secret;
//! how many tries signing takes depends on the secret key only through
//! values that are public afterwards (as in the standard).

use alloc::vec;
use alloc::vec::Vec;

use crate::keccak::Sponge;

const N: usize = 256;
const Q: i64 = 8380417;
const D: u32 = 13;
const TAU: usize = 60;
const LAMBDA_BYTES: usize = 64; // the commitment hash
const GAMMA1: i64 = 1 << 19;
const GAMMA2: i64 = (Q - 1) / 32;
const K: usize = 8;
const L: usize = 7;
const ETA: i64 = 2;
const BETA: i64 = TAU as i64 * ETA;
const OMEGA: usize = 75;

pub const PUBLIC: usize = 32 + 320 * K; // 2592
pub const SECRET: usize = 128 + 96 * (K + L) + 416 * K; // 4896
pub const SIGNATURE: usize = LAMBDA_BYTES + 640 * L + OMEGA + K; // 4627

type Poly = [i64; N];

/// 1753^BitRev8(i) mod q
const ZETAS: [i64; N] = {
    let mut z = [0i64; N];
    let mut i = 0;
    while i < N {
        let mut r = 0;
        let mut b = 0;
        while b < 8 {
            r |= ((i >> b) & 1) << (7 - b);
            b += 1;
        }
        let mut v = 1i64;
        let mut e = 0;
        while e < r {
            v = v * 1753 % Q;
            e += 1;
        }
        z[i] = v;
        i += 1;
    }
    z
};

fn ntt(w: &mut Poly) {
    let mut m = 0;
    let mut len = 128;
    while len >= 1 {
        for start in (0..N).step_by(2 * len) {
            m += 1;
            let z = ZETAS[m];
            for j in start..start + len {
                let t = z * w[j + len] % Q;
                w[j + len] = (w[j] - t).rem_euclid(Q);
                w[j] = (w[j] + t) % Q;
            }
        }
        len /= 2;
    }
}

fn ntt_inverse(w: &mut Poly) {
    let mut m = N;
    let mut len = 1;
    while len < N {
        for start in (0..N).step_by(2 * len) {
            m -= 1;
            let z = Q - ZETAS[m];
            for j in start..start + len {
                let t = w[j];
                w[j] = (t + w[j + len]) % Q;
                w[j + len] = z * (t - w[j + len]).rem_euclid(Q) % Q;
            }
        }
        len *= 2;
    }
    for x in w.iter_mut() {
        *x = *x * 8347681 % Q; // 256^-1
    }
}

fn mul_add(acc: &mut Poly, a: &Poly, b: &Poly) {
    for i in 0..N {
        acc[i] = (acc[i] + a[i] * b[i]) % Q;
    }
}

fn mul(a: &Poly, b: &Poly) -> Poly {
    core::array::from_fn(|i| a[i] * b[i] % Q)
}

/// The centered representative of r mod 2^D or 2 gamma2 and so on: in
/// (-a/2, a/2].
fn centered(r: i64, a: i64) -> i64 {
    let r = r.rem_euclid(a);
    if r > a / 2 { r - a } else { r }
}

fn shake256(parts: &[&[u8]], out: &mut [u8]) {
    let mut s = Sponge::shake256();
    for p in parts {
        s.absorb(p);
    }
    s.squeeze(out);
}

// --------------------------------------------------------------- sampling

/// RejNTTPoly: an element of A, already in the NTT domain.
fn rej_ntt(seed: &[u8], s: u8, r: u8) -> Poly {
    let mut x = Sponge::shake128();
    x.absorb(seed).absorb(&[s, r]);
    let mut a = [0i64; N];
    let mut j = 0;
    let mut c = [0u8; 3];
    while j < N {
        x.squeeze(&mut c);
        let v = c[0] as i64 | (c[1] as i64) << 8 | ((c[2] & 0x7F) as i64) << 16;
        if v < Q {
            a[j] = v;
            j += 1;
        }
    }
    a
}

fn expand_a(rho: &[u8]) -> Vec<[Poly; L]> {
    (0..K).map(|r| core::array::from_fn(|s| rej_ntt(rho, s as u8, r as u8))).collect()
}

/// RejBoundedPoly for eta = 2.
fn rej_bounded(seed: &[u8], nonce: u16) -> Poly {
    let mut x = Sponge::shake256();
    x.absorb(seed).absorb(&nonce.to_le_bytes());
    let mut a = [0i64; N];
    let mut j = 0;
    let mut z = [0u8; 1];
    while j < N {
        x.squeeze(&mut z);
        for b in [z[0] & 15, z[0] >> 4] {
            if b < 15 && j < N {
                a[j] = (2 - (b % 5) as i64).rem_euclid(Q);
                j += 1;
            }
        }
    }
    a
}

fn expand_mask(rho: &[u8], kappa: usize) -> [Poly; L] {
    core::array::from_fn(|r| {
        let mut v = [0u8; 640];
        shake256(&[rho, &((kappa + r) as u16).to_le_bytes()], &mut v);
        let mut p = unpack(&v, 20);
        p.iter_mut().for_each(|x| *x = (GAMMA1 - *x).rem_euclid(Q));
        p
    })
}

fn sample_in_ball(seed: &[u8]) -> Poly {
    let mut x = Sponge::shake256();
    x.absorb(seed);
    let mut s = [0u8; 8];
    x.squeeze(&mut s);
    let signs = u64::from_le_bytes(s);
    let mut c = [0i64; N];
    for (k, i) in (N - TAU..N).enumerate() {
        let mut j = [0u8; 1];
        loop {
            x.squeeze(&mut j);
            if j[0] as usize <= i {
                break;
            }
        }
        let j = j[0] as usize;
        c[i] = c[j];
        c[j] = if signs >> k & 1 == 1 { Q - 1 } else { 1 };
    }
    c
}

// --------------------------------------------------------------- encoding

/// Packs numbers of `bits` bits, little-endian.
fn pack(p: &Poly, bits: u32, out: &mut Vec<u8>) {
    let (mut acc, mut have) = (0u64, 0);
    for &x in p {
        acc |= (x as u64) << have;
        have += bits;
        while have >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            have -= 8;
        }
    }
}

fn unpack(b: &[u8], bits: u32) -> Poly {
    let mut p = [0i64; N];
    let (mut acc, mut have, mut at) = (0u64, 0, 0);
    for x in p.iter_mut() {
        while have < bits {
            acc |= (b[at] as u64) << have;
            at += 1;
            have += 8;
        }
        *x = (acc & ((1 << bits) - 1)) as i64;
        acc >>= bits;
        have -= bits;
    }
    p
}

/// BitPack(w, a, b): b - w, in the bits b + a needs.
fn pack_signed(p: &Poly, b: i64, bits: u32, out: &mut Vec<u8>) {
    pack(&p.map(|x| b - centered(x, Q)), bits, out);
}

fn unpack_signed(bytes: &[u8], b: i64, bits: u32) -> Poly {
    unpack(bytes, bits).map(|x| (b - x).rem_euclid(Q))
}

fn high_bits(r: i64) -> i64 {
    decompose(r).0
}

/// (r1, r0) with r = r1 * 2 gamma2 + r0.
fn decompose(r: i64) -> (i64, i64) {
    let r = r.rem_euclid(Q);
    let mut r0 = centered(r, 2 * GAMMA2);
    if r - r0 == Q - 1 {
        r0 -= 1;
        (0, r0)
    } else {
        ((r - r0) / (2 * GAMMA2), r0)
    }
}

fn use_hint(h: bool, r: i64) -> i64 {
    let (r1, r0) = decompose(r);
    match (h, r0 > 0) {
        (false, _) => r1,
        (true, true) => (r1 + 1) % 16,
        (true, false) => (r1 + 15) % 16,
    }
}

fn norm(p: &Poly) -> i64 {
    p.iter().map(|&x| centered(x, Q).abs()).max().unwrap_or(0)
}

fn w1_encode(w1: &[Poly]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128 * K);
    for p in w1 {
        pack(p, 4, &mut out);
    }
    out
}

fn hints_decode(y: &[u8]) -> Option<Vec<[bool; N]>> {
    let mut h = vec![[false; N]; K];
    let mut index = 0;
    for (i, hi) in h.iter_mut().enumerate() {
        let end = y[OMEGA + i] as usize;
        if end < index || end > OMEGA {
            return None;
        }
        let first = index;
        while index < end {
            if index > first && y[index - 1] >= y[index] {
                return None;
            }
            hi[y[index] as usize] = true;
            index += 1;
        }
    }
    y[index..OMEGA].iter().all(|&b| b == 0).then_some(h)
}

// ---------------------------------------------------------------- the keys

fn mat_vec(a: &[[Poly; L]], v: &[Poly; L]) -> Vec<Poly> {
    a.iter()
        .map(|row| {
            let mut acc = [0i64; N];
            for (x, y) in row.iter().zip(v) {
                mul_add(&mut acc, x, y);
            }
            acc
        })
        .collect()
}

/// A key pair from a 32-byte seed (Algorithm 6): public and secret keys.
pub fn key_pair(xi: &[u8; 32]) -> (Vec<u8>, Vec<u8>) {
    let mut h = [0u8; 128];
    shake256(&[xi, &[K as u8, L as u8]], &mut h);
    let (rho, rest) = h.split_at(32);
    let (rho2, key) = rest.split_at(64);
    let a = expand_a(rho);
    let s1: [Poly; L] = core::array::from_fn(|r| rej_bounded(rho2, r as u16));
    let s2: [Poly; K] = core::array::from_fn(|r| rej_bounded(rho2, (L + r) as u16));
    let mut s1_hat = s1;
    s1_hat.iter_mut().for_each(ntt);
    let mut t = mat_vec(&a, &s1_hat);
    let mut public = rho.to_vec();
    let mut t0s = Vec::with_capacity(K);
    for (ti, s2i) in t.iter_mut().zip(&s2) {
        ntt_inverse(ti);
        let mut t1 = [0i64; N];
        let mut t0 = [0i64; N];
        for j in 0..N {
            let r = (ti[j] + s2i[j]) % Q;
            let low = centered(r, 1 << D);
            t1[j] = (r - low) >> D;
            t0[j] = low.rem_euclid(Q);
        }
        pack(&t1, 10, &mut public);
        t0s.push(t0);
    }
    let mut tr = [0u8; 64];
    shake256(&[&public], &mut tr);
    let mut secret = [rho, key, &tr].concat();
    for p in s1.iter().chain(&s2) {
        pack_signed(p, ETA, 3, &mut secret);
    }
    for p in &t0s {
        pack_signed(p, 1 << (D - 1), 13, &mut secret);
    }
    (public, secret)
}

/// The message as signed: no pre-hash, with a context of up to 255 bytes.
fn framed(context: &[u8], message: &[u8]) -> Vec<u8> {
    [&[0, context.len() as u8][..], context, message].concat()
}

/// Signs (Algorithm 2); `rnd` is 32 fresh random bytes (all zeros gives the
/// deterministic variant).
pub fn sign(secret: &[u8], context: &[u8], message: &[u8], rnd: &[u8; 32]) -> Vec<u8> {
    assert!(secret.len() == SECRET && context.len() < 256);
    let (rho, rest) = secret.split_at(32);
    let (key, rest) = rest.split_at(32);
    let (tr, rest) = rest.split_at(64);
    let mut s1: [Poly; L] = core::array::from_fn(|i| unpack_signed(&rest[96 * i..], ETA, 3));
    let mut s2: [Poly; K] = core::array::from_fn(|i| unpack_signed(&rest[96 * (L + i)..], ETA, 3));
    let t0_bytes = &rest[96 * (K + L)..];
    let mut t0: [Poly; K] = core::array::from_fn(|i| unpack_signed(&t0_bytes[416 * i..], 1 << (D - 1), 13));
    s1.iter_mut().chain(s2.iter_mut()).chain(t0.iter_mut()).for_each(ntt);
    let a = expand_a(rho);
    let mut mu = [0u8; 64];
    shake256(&[tr, &framed(context, message)], &mut mu);
    let mut rho2 = [0u8; 64];
    shake256(&[key, rnd, &mu], &mut rho2);

    let mut kappa = 0;
    loop {
        let y = expand_mask(&rho2, kappa);
        kappa += L;
        let mut y_hat = y;
        y_hat.iter_mut().for_each(ntt);
        let mut w = mat_vec(&a, &y_hat);
        w.iter_mut().for_each(ntt_inverse);
        let w1: Vec<Poly> = w.iter().map(|p| p.map(high_bits)).collect();
        let mut c_tilde = [0u8; LAMBDA_BYTES];
        shake256(&[&mu, &w1_encode(&w1)], &mut c_tilde);
        let mut c = sample_in_ball(&c_tilde);
        ntt(&mut c);

        let z: Vec<Poly> = (0..L)
            .map(|i| {
                let mut cs1 = mul(&c, &s1[i]);
                ntt_inverse(&mut cs1);
                core::array::from_fn(|j| (y[i][j] + cs1[j]) % Q)
            })
            .collect();
        let mut ok = z.iter().all(|p| norm(p) < GAMMA1 - BETA);
        let mut hints = vec![[false; N]; K];
        let mut ones = 0;
        for i in 0..K {
            let mut cs2 = mul(&c, &s2[i]);
            ntt_inverse(&mut cs2);
            let r: Poly = core::array::from_fn(|j| (w[i][j] - cs2[j]).rem_euclid(Q));
            ok &= r.iter().all(|&x| decompose(x).1.abs() < GAMMA2 - BETA);
            let mut ct0 = mul(&c, &t0[i]);
            ntt_inverse(&mut ct0);
            ok &= norm(&ct0) < GAMMA2;
            for j in 0..N {
                // MakeHint(-ct0, w - cs2 + ct0)
                let h = high_bits(r[j]) != high_bits(r[j] + ct0[j]);
                hints[i][j] = h;
                ones += h as usize;
            }
        }
        if !ok || ones > OMEGA {
            continue;
        }
        let mut sig = c_tilde.to_vec();
        for p in &z {
            pack_signed(p, GAMMA1, 20, &mut sig);
        }
        let mut h = [0u8; OMEGA + K];
        let mut index = 0;
        for (i, hi) in hints.iter().enumerate() {
            for (j, &bit) in hi.iter().enumerate() {
                if bit {
                    h[index] = j as u8;
                    index += 1;
                }
            }
            h[OMEGA + i] = index as u8;
        }
        sig.extend_from_slice(&h);
        return sig;
    }
}

/// Checks a signature (Algorithm 3).
pub fn verify(public: &[u8], context: &[u8], message: &[u8], sig: &[u8]) -> bool {
    if public.len() != PUBLIC || sig.len() != SIGNATURE || context.len() > 255 {
        return false;
    }
    let (rho, t1_bytes) = public.split_at(32);
    let (c_tilde, rest) = sig.split_at(LAMBDA_BYTES);
    let z: [Poly; L] = core::array::from_fn(|i| unpack_signed(&rest[640 * i..], GAMMA1, 20));
    let Some(hints) = hints_decode(&rest[640 * L..]) else { return false };
    if z.iter().any(|p| norm(p) >= GAMMA1 - BETA) {
        return false;
    }
    let a = expand_a(rho);
    let mut tr = [0u8; 64];
    shake256(&[public], &mut tr);
    let mut mu = [0u8; 64];
    shake256(&[&tr, &framed(context, message)], &mut mu);
    let mut c = sample_in_ball(c_tilde);
    ntt(&mut c);
    let mut z_hat = z;
    z_hat.iter_mut().for_each(ntt);
    let az = mat_vec(&a, &z_hat);
    let mut w1 = Vec::with_capacity(K);
    for i in 0..K {
        let mut t1 = unpack(&t1_bytes[320 * i..], 10).map(|x| (x << D) % Q);
        ntt(&mut t1);
        let ct1 = mul(&c, &t1);
        let mut w: Poly = core::array::from_fn(|j| (az[i][j] - ct1[j]).rem_euclid(Q));
        ntt_inverse(&mut w);
        w1.push(core::array::from_fn(|j| use_hint(hints[i][j], w[j])));
    }
    let mut again = [0u8; LAMBDA_BYTES];
    shake256(&[&mu, &w1_encode(&w1)], &mut again);
    again[..] == *c_tilde
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    const VECTORS: &str = include_str!("../../tests/host/mldsa_vectors.txt");

    /// Keys from seeds, deterministic signatures, and OpenSSL's randomized
    /// ones, as OpenSSL makes them.
    #[test]
    fn as_openssl() {
        let mut n = 0;
        for line in VECTORS.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split(' ').collect();
            let (seed, context, message) = (unhex(f[0]), unhex(f[3]), unhex(f[4]));
            let (public, secret) = key_pair(&seed.try_into().unwrap());
            assert_eq!(public, unhex(f[1]));
            assert_eq!(secret, unhex(f[2]));
            let ours = sign(&secret, &context, &message, &[0; 32]);
            assert_eq!(ours, unhex(f[5]), "deterministic signature");
            let theirs = unhex(f[6]);
            assert!(verify(&public, &context, &message, &theirs));
            assert!(!verify(&public, b"other", &message, &theirs));
            let mut bad = theirs.clone();
            bad[100] ^= 1;
            assert!(!verify(&public, &context, &message, &bad));
            let mut bad = theirs.clone();
            bad[SIGNATURE - 1] ^= 1; // the hints
            assert!(!verify(&public, &context, &message, &bad));
            n += 1;
        }
        assert!(n >= 3);
    }

    #[test]
    fn hedged() {
        let (public, secret) = key_pair(&[4; 32]);
        let a = sign(&secret, b"ctx", b"message", &[1; 32]);
        let b = sign(&secret, b"ctx", b"message", &[2; 32]);
        assert_ne!(a, b);
        assert!(verify(&public, b"ctx", b"message", &a) && verify(&public, b"ctx", b"message", &b));
        assert!(!verify(&public, b"ctx", b"messagE", &a));
        assert!(!verify(&key_pair(&[5; 32]).0, b"ctx", b"message", &a));
    }
}

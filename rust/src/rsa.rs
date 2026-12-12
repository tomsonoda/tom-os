// SPDX-License-Identifier: GPL-2.0-only
//! Checking RSA signatures (RFC 8017): PKCS #1 v1.5 and PSS, with SHA-256.
//!
//! Only checking: everything here is public (keys, signatures, messages),
//! so the arithmetic need not hide anything and is written plainly.

use alloc::vec;
use alloc::vec::Vec;

use crate::sha256::sha256;

/// A public key: the modulus (big-endian, without leading zeros) and the
/// exponent.
#[derive(Clone, Debug, PartialEq)]
pub struct Public {
    pub n: Vec<u8>,
    pub e: u32,
}

/// A number in 32-bit limbs, least significant first.
type Num = Vec<u32>;

fn from_bytes(b: &[u8], limbs: usize) -> Num {
    let mut n = vec![0u32; limbs];
    for (i, &byte) in b.iter().rev().enumerate() {
        n[i / 4] |= (byte as u32) << (8 * (i % 4));
    }
    n
}

fn to_bytes(n: &Num, len: usize) -> Vec<u8> {
    (0..len).rev().map(|i| (n.get(i / 4).copied().unwrap_or(0) >> (8 * (i % 4))) as u8).collect()
}

fn at_least(a: &[u32], b: &[u32]) -> bool {
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn subtract(a: &mut [u32], b: &[u32]) {
    let mut borrow = 0i64;
    for i in 0..a.len() {
        let v = a[i] as i64 - b[i] as i64 - borrow;
        a[i] = v as u32;
        borrow = (v < 0) as i64;
    }
}

/// a * b mod m (a and b below m, all of m's length).
fn mul_mod(a: &Num, b: &Num, m: &Num) -> Num {
    let k = m.len();
    let mut p = vec![0u32; 2 * k];
    for i in 0..k {
        let mut carry = 0u64;
        for j in 0..k {
            let v = p[i + j] as u64 + a[i] as u64 * b[j] as u64 + carry;
            p[i + j] = v as u32;
            carry = v >> 32;
        }
        p[i + k] = carry as u32;
    }
    // reduce bit by bit, from the top: r = 2 r + bit, minus m when it fits
    let mut r = vec![0u32; k + 1];
    let mut m1 = m.clone();
    m1.push(0);
    for bit in (0..64 * k).rev() {
        let mut top = (p[bit / 32] >> (bit % 32)) & 1;
        for limb in r.iter_mut() {
            let next = *limb >> 31;
            *limb = *limb << 1 | top;
            top = next;
        }
        if at_least(&r, &m1) {
            subtract(&mut r, &m1);
        }
    }
    r.truncate(k);
    r
}

/// signature ^ e mod n, as many bytes as n has; None if the signature is
/// not a number below n of n's length.
fn public_op(key: &Public, sig: &[u8]) -> Option<Vec<u8>> {
    let len = key.n.len();
    if sig.len() != len || len < 256 || key.n[0] == 0 || key.e < 3 || key.e % 2 == 0 {
        return None; // (less than 2048 bits is not accepted)
    }
    let k = len.div_ceil(4);
    let m = from_bytes(&key.n, k);
    let s = from_bytes(sig, k);
    if at_least(&s, &m) {
        return None;
    }
    let mut r = s.clone();
    for bit in (0..31 - key.e.leading_zeros()).rev() {
        r = mul_mod(&r, &r, &m);
        if key.e >> bit & 1 == 1 {
            r = mul_mod(&r, &s, &m);
        }
    }
    Some(to_bytes(&r, len))
}

/// DigestInfo for SHA-256, before the hash
const SHA256_INFO: [u8; 19] = [0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20];

/// RSASSA-PKCS1-v1_5 with SHA-256, given the message's hash.
pub fn verify_pkcs1_sha256(key: &Public, hash: &[u8; 32], sig: &[u8]) -> bool {
    let Some(em) = public_op(key, sig) else { return false };
    let mut want = vec![0xFFu8; em.len()];
    want[0] = 0;
    want[1] = 1;
    let tail = em.len() - SHA256_INFO.len() - 32;
    want[tail - 1] = 0;
    want[tail..tail + SHA256_INFO.len()].copy_from_slice(&SHA256_INFO);
    want[tail + SHA256_INFO.len()..].copy_from_slice(hash);
    em == want
}

/// MGF1 with SHA-256.
fn mgf1(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 32);
    let mut counter = 0u32;
    while out.len() < len {
        out.extend_from_slice(&sha256(&[seed, &counter.to_be_bytes()].concat()));
        counter += 1;
    }
    out.truncate(len);
    out
}

/// RSASSA-PSS with SHA-256, MGF1-SHA-256 and a 32-byte salt (TLS 1.3's
/// rsa_pss_rsae_sha256), given the message's hash.
pub fn verify_pss_sha256(key: &Public, hash: &[u8; 32], sig: &[u8]) -> bool {
    let Some(em) = public_op(key, sig) else { return false };
    let bits = key.n.len() * 8 - key.n[0].leading_zeros() as usize - 1; // emBits
    let em = &em[em.len() - bits.div_ceil(8)..];
    if em.len() != bits.div_ceil(8) || em.len() < 32 + 32 + 2 || em[em.len() - 1] != 0xBC {
        return false;
    }
    let (masked, h) = em[..em.len() - 1].split_at(em.len() - 33);
    let unused = 8 * em.len() - bits;
    if unused > 0 && masked[0] >> (8 - unused) != 0 {
        return false;
    }
    let mut db: Vec<u8> = masked.iter().zip(mgf1(h, masked.len())).map(|(a, b)| a ^ b).collect();
    db[0] &= 0xFF >> unused;
    let (pad, salt) = db.split_at(db.len() - 32);
    let Some((&one, zeros)) = pad.split_last() else { return false };
    if one != 1 || zeros.iter().any(|&b| b != 0) {
        return false;
    }
    sha256(&[&[0u8; 8][..], hash, salt].concat()) == h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    const VECTORS: &str = include_str!("../../tests/host/rsa_vectors.txt");

    /// Signatures made by OpenSSL, and the same with a bit changed.
    #[test]
    fn as_openssl() {
        let mut n = 0;
        for line in VECTORS.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = line.split(' ').collect();
            let key = Public { n: unhex(f[1]), e: f[2].parse().unwrap() };
            let hash = sha256(&unhex(f[3]));
            let sig = unhex(f[4]);
            let check = |sig: &[u8]| match f[0] {
                "pkcs1" => verify_pkcs1_sha256(&key, &hash, sig),
                "pss" => verify_pss_sha256(&key, &hash, sig),
                _ => panic!("{line}"),
            };
            assert!(check(&sig), "{line}");
            for i in [0, sig.len() / 2, sig.len() - 1] {
                let mut bad = sig.clone();
                bad[i] ^= 1;
                assert!(!check(&bad));
            }
            assert!(!check(&sig[1..]));
            let other = sha256(b"something else");
            assert!(!match f[0] {
                "pkcs1" => verify_pkcs1_sha256(&key, &other, &sig),
                _ => verify_pss_sha256(&key, &other, &sig),
            });
            n += 1;
        }
        assert!(n >= 6);
    }
}

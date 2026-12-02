// SPDX-License-Identifier: GPL-2.0-only
//! Curve25519: Ed25519 signatures (RFC 8032) and X25519 key agreement
//! (RFC 7748).
//!
//! Written for being clear more than fast. What depends on a secret (the
//! key and the scalar) does not choose which code runs or which memory is
//! read; what is public (signatures being checked) may.

use crate::sha512::sha512;

// ------------------------------------------------------------- the field

/// A number modulo p = 2^255 - 19, in five limbs of 51 bits.
#[derive(Clone, Copy)]
struct Fe([u64; 5]);

const MASK: u64 = (1 << 51) - 1;

impl Fe {
    const ZERO: Fe = Fe([0; 5]);
    const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    fn small(n: u64) -> Fe {
        Fe([n, 0, 0, 0, 0])
    }

    /// Carries, so that every limb is below 2^51 (plus a little in the
    /// first).
    fn carry(mut l: [u64; 5]) -> Fe {
        for _ in 0..2 {
            for i in 0..4 {
                l[i + 1] += l[i] >> 51;
                l[i] &= MASK;
            }
            l[0] += 19 * (l[4] >> 51);
            l[4] &= MASK;
        }
        Fe(l)
    }

    /// The low 255 bits; the top bit is left out.
    fn from_bytes(b: &[u8; 32]) -> Fe {
        let word = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        Fe([
            word(0) & MASK,
            word(6) >> 3 & MASK,
            word(12) >> 6 & MASK,
            word(19) >> 1 & MASK,
            word(24) >> 12 & MASK,
        ])
    }

    /// The one number below p.
    fn to_bytes(self) -> [u8; 32] {
        let mut l = Fe::carry(self.0).0;
        l[1] += l[0] >> 51;
        l[0] &= MASK;
        // now below 2^255; take p away if it is not below p
        let mut t = l;
        t[0] += 19;
        for i in 0..4 {
            t[i + 1] += t[i] >> 51;
            t[i] &= MASK;
        }
        let over = (t[4] >> 51).wrapping_neg(); // all ones if l >= p
        t[4] &= MASK;
        for i in 0..5 {
            l[i] = l[i] & !over | t[i] & over;
        }
        let mut out = [0u8; 32];
        let mut acc: u128 = 0;
        let mut bits = 0;
        let mut at = 0;
        for limb in l {
            acc |= (limb as u128) << bits;
            bits += 51;
            while bits >= 8 && at < 32 {
                out[at] = acc as u8;
                acc >>= 8;
                bits -= 8;
                at += 1;
            }
        }
        if at < 32 {
            out[at] = acc as u8;
        }
        out
    }

    fn add(self, o: Fe) -> Fe {
        let mut l = self.0;
        for i in 0..5 {
            l[i] += o.0[i];
        }
        Fe::carry(l)
    }

    fn sub(self, o: Fe) -> Fe {
        // add 4p first, so that nothing goes below zero
        let four_p = [0x1F_FFFF_FFFF_FFB4, 0x1F_FFFF_FFFF_FFFC, 0x1F_FFFF_FFFF_FFFC, 0x1F_FFFF_FFFF_FFFC, 0x1F_FFFF_FFFF_FFFC];
        let mut l = self.0;
        for i in 0..5 {
            l[i] = l[i] + four_p[i] - o.0[i];
        }
        Fe::carry(l)
    }

    fn neg(self) -> Fe {
        Fe::ZERO.sub(self)
    }

    fn mul(self, o: Fe) -> Fe {
        let (a, b) = (self.0.map(u128::from), o.0.map(u128::from));
        let b19 = b.map(|x| x * 19);
        let r = [
            a[0] * b[0] + a[1] * b19[4] + a[2] * b19[3] + a[3] * b19[2] + a[4] * b19[1],
            a[0] * b[1] + a[1] * b[0] + a[2] * b19[4] + a[3] * b19[3] + a[4] * b19[2],
            a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b19[4] + a[4] * b19[3],
            a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b19[4],
            a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0],
        ];
        let mut l = [0u64; 5];
        let mut c: u128 = 0;
        for i in 0..5 {
            let v = r[i] + c;
            l[i] = v as u64 & MASK;
            c = v >> 51;
        }
        l[0] += 19 * c as u64; // c is below 2^64 / 19 here
        Fe::carry(l)
    }

    fn square(self) -> Fe {
        self.mul(self)
    }

    /// self^e, e given in little-endian bytes (a public number).
    fn pow(self, e: &[u8; 32]) -> Fe {
        let mut r = Fe::ONE;
        for i in (0..256).rev() {
            r = r.square();
            if e[i / 8] >> (i % 8) & 1 == 1 {
                r = r.mul(self);
            }
        }
        r
    }

    fn invert(self) -> Fe {
        let mut e = [0xFF; 32]; // p - 2 = 2^255 - 21
        e[0] = 0xEB;
        e[31] = 0x7F;
        self.pow(&e)
    }

    fn equals(self, o: Fe) -> bool {
        self.to_bytes() == o.to_bytes()
    }

    fn is_negative(self) -> bool {
        self.to_bytes()[0] & 1 == 1
    }

    /// a if pick, else b, without a branch.
    fn select(pick: bool, a: Fe, b: Fe) -> Fe {
        let m = (pick as u64).wrapping_neg();
        let mut l = [0; 5];
        for i in 0..5 {
            l[i] = a.0[i] & m | b.0[i] & !m;
        }
        Fe(l)
    }
}

/// d = -121665 / 121666
fn d() -> Fe {
    Fe::small(121665).neg().mul(Fe::small(121666).invert())
}

/// The square root of -1: 2^((p - 1) / 4).
fn sqrt_m1() -> Fe {
    let mut e = [0xFF; 32]; // 2^253 - 5
    e[0] = 0xFB;
    e[31] = 0x1F;
    Fe::small(2).pow(&e)
}

// ------------------------------------------------------------ the points

/// A point of the twisted Edwards curve -x^2 + y^2 = 1 + d x^2 y^2, as
/// (X : Y : Z : T) with x = X/Z, y = Y/Z, x y = T/Z.
#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl Point {
    const NEUTRAL: Point = Point { x: Fe::ZERO, y: Fe::ONE, z: Fe::ONE, t: Fe::ZERO };

    /// A formula that works for any two points, the same one also twice.
    fn add(&self, o: &Point, d2: Fe) -> Point {
        let a = self.y.sub(self.x).mul(o.y.sub(o.x));
        let b = self.y.add(self.x).mul(o.y.add(o.x));
        let c = self.t.mul(d2).mul(o.t);
        let d = self.z.add(self.z).mul(o.z);
        let (e, f, g, h) = (b.sub(a), d.sub(c), d.add(c), b.add(a));
        Point { x: e.mul(f), y: g.mul(h), t: e.mul(h), z: f.mul(g) }
    }

    /// n times the point; n in little-endian bytes. The same steps for
    /// every n.
    fn times(&self, n: &[u8; 32]) -> Point {
        let d2 = d().add(d());
        let mut r = Point::NEUTRAL;
        for i in (0..256).rev() {
            r = r.add(&r, d2);
            let with = r.add(self, d2);
            let bit = n[i / 8] >> (i % 8) & 1 == 1;
            r = Point {
                x: Fe::select(bit, with.x, r.x),
                y: Fe::select(bit, with.y, r.y),
                z: Fe::select(bit, with.z, r.z),
                t: Fe::select(bit, with.t, r.t),
            };
        }
        r
    }

    fn encode(&self) -> [u8; 32] {
        let zi = self.z.invert();
        let (x, y) = (self.x.mul(zi), self.y.mul(zi));
        let mut out = y.to_bytes();
        out[31] |= (x.is_negative() as u8) << 7;
        out
    }

    /// RFC 8032, 5.1.3. None if it is not a point, or not written the one
    /// way a point is written.
    fn decode(b: &[u8; 32]) -> Option<Point> {
        let y = Fe::from_bytes(b);
        let mut low = *b;
        low[31] &= 0x7F;
        if y.to_bytes() != low {
            return None; // y is not below p
        }
        let sign = b[31] >> 7 == 1;
        let yy = y.square();
        let (u, v) = (yy.sub(Fe::ONE), d().mul(yy).add(Fe::ONE));
        let v3 = v.square().mul(v);
        let mut e = [0xFF; 32]; // (p - 5) / 8 = 2^252 - 3
        e[0] = 0xFD;
        e[31] = 0x0F;
        let mut x = u.mul(v3).mul(u.mul(v3.square().mul(v)).pow(&e));
        let vxx = v.mul(x.square());
        if vxx.equals(u.neg()) {
            x = x.mul(sqrt_m1());
        } else if !vxx.equals(u) {
            return None;
        }
        if x.equals(Fe::ZERO) && sign {
            return None;
        }
        if x.is_negative() != sign {
            x = x.neg();
        }
        Some(Point { x, y, z: Fe::ONE, t: x.mul(y) })
    }

    fn base() -> Point {
        let mut b = [0x66; 32];
        b[0] = 0x58;
        Point::decode(&b).unwrap()
    }
}

// --------------------------------------------- numbers modulo the order

/// L, the order of the base point: 2^252 + 27742317777372353535851937790883648493
const L: [u64; 4] = [0x5812_631A_5CF5_D3ED, 0x14DE_F9DE_A2F7_9CD6, 0, 0x1000_0000_0000_0000];

fn below_l(n: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if n[i] != L[i] {
            return n[i] < L[i];
        }
    }
    false
}

/// A number of up to 512 bits (little-endian words) modulo L, a bit at a
/// time. The same steps for every number.
fn mod_l(words: &[u64; 8]) -> [u8; 32] {
    let mut r = [0u64; 4];
    for i in (0..512).rev() {
        // r = 2 r + bit; r < 2 L < 2^254, so it fits
        let mut carry = words[i / 64] >> (i % 64) & 1;
        for w in r.iter_mut() {
            let next = *w >> 63;
            *w = *w << 1 | carry;
            carry = next;
        }
        // r -= L if r >= L
        let mut t = [0u64; 4];
        let mut borrow = 0u64;
        for j in 0..4 {
            let (a, b1) = r[j].overflowing_sub(L[j]);
            let (a, b2) = a.overflowing_sub(borrow);
            t[j] = a;
            borrow = (b1 | b2) as u64;
        }
        let keep = borrow.wrapping_neg(); // all ones if r < L
        for j in 0..4 {
            r[j] = r[j] & keep | t[j] & !keep;
        }
    }
    let mut out = [0u8; 32];
    out.chunks_exact_mut(8).zip(r).for_each(|(o, w)| o.copy_from_slice(&w.to_le_bytes()));
    out
}

fn words<const N: usize>(b: &[u8]) -> [u64; N] {
    let mut w = [0u64; N];
    for (w, c) in w.iter_mut().zip(b.chunks(8)) {
        let mut x = [0u8; 8];
        x[..c.len()].copy_from_slice(c);
        *w = u64::from_le_bytes(x);
    }
    w
}

fn reduce64(h: &[u8; 64]) -> [u8; 32] {
    mod_l(&words::<8>(h))
}

/// (a b + c) mod L
fn mul_add(a: &[u8; 32], b: &[u8; 32], c: &[u8; 32]) -> [u8; 32] {
    let (a, b) = (words::<4>(a), words::<4>(b));
    let mut p = [0u64; 8];
    for i in 0..4 {
        let mut carry: u128 = 0;
        for j in 0..4 {
            let v = a[i] as u128 * b[j] as u128 + p[i + j] as u128 + carry;
            p[i + j] = v as u64;
            carry = v >> 64;
        }
        p[i + 4] = carry as u64;
    }
    let mut carry = 0u128;
    for (i, w) in words::<4>(c).into_iter().chain([0; 4]).enumerate() {
        let v = p[i] as u128 + w as u128 + carry;
        p[i] = v as u64;
        carry = v >> 64;
    }
    mod_l(&p)
}

// ----------------------------------------------------------------- Ed25519

/// A signing key: its seed (the secret), and what follows from it.
pub struct SigningKey {
    scalar: [u8; 32],
    prefix: [u8; 32],
    pub public: [u8; 32],
}

impl SigningKey {
    pub fn from_seed(seed: &[u8; 32]) -> SigningKey {
        let h = sha512(&[seed]);
        let mut scalar: [u8; 32] = h[..32].try_into().unwrap();
        scalar[0] &= 248;
        scalar[31] &= 127;
        scalar[31] |= 64;
        let public = Point::base().times(&scalar).encode();
        SigningKey { scalar, prefix: h[32..].try_into().unwrap(), public }
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        let r = reduce64(&sha512(&[&self.prefix, message]));
        let big_r = Point::base().times(&r).encode();
        let k = reduce64(&sha512(&[&big_r, &self.public, message]));
        let s = mul_add(&k, &self.scalar, &r);
        let mut sig = [0u8; 64];
        sig[..32].copy_from_slice(&big_r);
        sig[32..].copy_from_slice(&s);
        sig
    }
}

/// Whether the signature is the public key's, of the message.
pub fn verify(public: &[u8; 32], message: &[u8], sig: &[u8; 64]) -> bool {
    let (big_r, s): (&[u8; 32], &[u8; 32]) = (sig[..32].try_into().unwrap(), sig[32..].try_into().unwrap());
    if !below_l(&words::<4>(s)) {
        return false;
    }
    let (Some(a), Some(_)) = (Point::decode(public), Point::decode(big_r)) else { return false };
    let k = reduce64(&sha512(&[big_r, public, message]));
    // [s]B - [k]A must be R
    let minus_a = Point { x: a.x.neg(), t: a.t.neg(), ..a };
    let d2 = d().add(d());
    Point::base().times(s).add(&minus_a.times(&k), d2).encode() == *big_r
}

// ------------------------------------------------------------------ X25519

/// The scalar times the point u (RFC 7748, 5).
pub fn x25519(scalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x1 = Fe::from_bytes(u);
    let (mut x2, mut z2, mut x3, mut z3) = (Fe::ONE, Fe::ZERO, x1, Fe::ONE);
    let mut swap = false;
    let a24 = Fe::small(121665);
    for t in (0..255).rev() {
        let bit = k[t / 8] >> (t % 8) & 1 == 1;
        swap ^= bit;
        (x2, x3) = (Fe::select(swap, x3, x2), Fe::select(swap, x2, x3));
        (z2, z3) = (Fe::select(swap, z3, z2), Fe::select(swap, z2, z3));
        swap = bit;
        let (a, b, c, d) = (x2.add(z2), x2.sub(z2), x3.add(z3), x3.sub(z3));
        let (aa, bb) = (a.square(), b.square());
        let e = aa.sub(bb);
        let (da, cb) = (d.mul(a), c.mul(b));
        x3 = da.add(cb).square();
        z3 = x1.mul(da.sub(cb).square());
        x2 = aa.mul(bb);
        z2 = e.mul(aa.add(a24.mul(e)));
    }
    (x2, x3) = (Fe::select(swap, x3, x2), Fe::select(swap, x2, x3));
    (z2, z3) = (Fe::select(swap, z3, z2), Fe::select(swap, z2, z3));
    let _ = (x3, z3);
    x2.mul(z2.invert()).to_bytes()
}

/// The public key of an X25519 secret.
pub fn x25519_public(secret: &[u8; 32]) -> [u8; 32] {
    let mut nine = [0u8; 32];
    nine[0] = 9;
    x25519(secret, &nine)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex<const N: usize>(s: &str) -> [u8; N] {
        let v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
        v.try_into().unwrap()
    }

    fn unhex_vec(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// Made with OpenSSL by tests/host/curve_vectors.py.
    const VECTORS: &str = include_str!("../../tests/host/curve_vectors.txt");

    #[test]
    fn ed25519_as_openssl() {
        let mut n = 0;
        for line in VECTORS.lines().filter(|l| l.starts_with("ed25519 ")) {
            let f: Vec<&str> = line.split(' ').collect();
            let (seed, public, message, sig) = (unhex::<32>(f[1]), unhex::<32>(f[2]), unhex_vec(f[3]), unhex::<64>(f[4]));
            let key = SigningKey::from_seed(&seed);
            assert_eq!(key.public, public, "{line}");
            assert_eq!(key.sign(&message), sig, "{line}");
            assert!(verify(&public, &message, &sig));
            n += 1;
        }
        assert!(n >= 20);
    }

    #[test]
    fn x25519_as_openssl() {
        let mut n = 0;
        for line in VECTORS.lines().filter(|l| l.starts_with("x25519 ")) {
            let f: Vec<&str> = line.split(' ').collect();
            let (a, a_pub, b_pub, shared) = (unhex::<32>(f[1]), unhex::<32>(f[2]), unhex::<32>(f[3]), unhex::<32>(f[4]));
            assert_eq!(x25519_public(&a), a_pub, "{line}");
            assert_eq!(x25519(&a, &b_pub), shared, "{line}");
            n += 1;
        }
        assert!(n >= 20);
    }

    /// RFC 7748, 5.2, the first example.
    #[test]
    fn x25519_rfc() {
        let k = unhex::<32>("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let u = unhex::<32>("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        assert_eq!(x25519(&k, &u), unhex::<32>("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"));
    }

    #[test]
    fn wrong_signatures() {
        let key = SigningKey::from_seed(&[7; 32]);
        let sig = key.sign(b"an app");
        assert!(verify(&key.public, b"an app", &sig));
        assert!(!verify(&key.public, b"an app!", &sig));
        assert!(!verify(&SigningKey::from_seed(&[8; 32]).public, b"an app", &sig));
        for i in 0..64 {
            for bit in [0, 3, 7] {
                let mut bad = sig;
                bad[i] ^= 1 << bit;
                assert!(!verify(&key.public, b"an app", &bad), "byte {i} bit {bit}");
            }
        }
        // s + L is the same number, written another way: refused
        let mut other = sig;
        let s = words::<4>(&sig[32..]);
        let mut carry = 0u128;
        for j in 0..4 {
            let v = s[j] as u128 + L[j] as u128 + carry;
            other[32 + j * 8..40 + j * 8].copy_from_slice(&(v as u64).to_le_bytes());
            carry = v >> 64;
        }
        assert!(!verify(&key.public, b"an app", &other));
        // a public key that is not a point
        let mut not = key.public;
        not[0] ^= 1;
        assert!(Point::decode(&not).is_none() || !verify(&not, b"an app", &sig));
        assert!(!verify(&[0xFF; 32], b"an app", &sig));
    }

    #[test]
    fn modulo_l() {
        // L itself is 0, L - 1 stays, 2^512 - 1 as Python says
        let mut l = [0u64; 8];
        l[..4].copy_from_slice(&L);
        assert_eq!(mod_l(&l), [0; 32]);
        l[0] -= 1;
        assert_eq!(&mod_l(&l)[..8], &(L[0] - 1).to_le_bytes());
        assert_eq!(
            mod_l(&[u64::MAX; 8]),
            unhex::<32>(VECTORS.lines().find_map(|l| l.strip_prefix("max_mod_l ")).unwrap())
        );
    }
}

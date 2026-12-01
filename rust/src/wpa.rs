// SPDX-License-Identifier: GPL-2.0-only
//! WPA2 with a shared key (CCMP): the key derivations and the exchange of
//! keys with an access point (IEEE 802.11, 12.7). No access to hardware:
//! the radio encrypts.

use alloc::vec::Vec;

// ------------------------------------------------------------------ SHA-1

struct Sha1 {
    h: [u32; 5],
    block: [u8; 64],
    len: u64,
}

impl Sha1 {
    fn new() -> Sha1 {
        Sha1 { h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0], block: [0; 64], len: 0 }
    }

    fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.block[(self.len % 64) as usize] = b;
            self.len += 1;
            if self.len % 64 == 0 {
                self.compress();
            }
        }
    }

    fn compress(&mut self) {
        let mut w = [0u32; 80];
        for (w, b) in w.iter_mut().zip(self.block.chunks_exact(4)) {
            *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.h;
        for (i, w) in w.into_iter().enumerate() {
            let (f, k) = match i {
                0..20 => (b & c | !b & d, 0x5A827999),
                20..40 => (b ^ c ^ d, 0x6ED9EBA1),
                40..60 => (b & c | b & d | c & d, 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (h, v) in self.h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    }

    fn finish(mut self) -> [u8; 20] {
        let bits = self.len * 8;
        self.update(&[0x80]);
        while self.len % 64 != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0; 20];
        for (o, h) in out.chunks_exact_mut(4).zip(self.h) {
            o.copy_from_slice(&h.to_be_bytes());
        }
        out
    }
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let mut s = Sha1::new();
        s.update(key);
        k[..20].copy_from_slice(&s.finish());
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha1::new();
    inner.update(&k.map(|b| b ^ 0x36));
    parts.iter().for_each(|p| inner.update(p));
    let mut outer = Sha1::new();
    outer.update(&k.map(|b| b ^ 0x5C));
    outer.update(&inner.finish());
    outer.finish()
}

/// The key a password stands for, in the network `ssid`.
pub fn master_key(password: &[u8], ssid: &[u8]) -> [u8; 32] {
    let mut key = [0; 32];
    for (i, part) in key.chunks_mut(20).enumerate() {
        let mut u = hmac(password, &[ssid, &(i as u32 + 1).to_be_bytes()]);
        let mut t = u;
        for _ in 1..4096 {
            u = hmac(password, &[&u]);
            t.iter_mut().zip(u).for_each(|(t, u)| *t ^= u);
        }
        part.copy_from_slice(&t[..part.len()]);
    }
    key
}

/// A number that has not been used before, from two that change.
pub fn nonce(master: &[u8; 32], a: u64, b: u64) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(&prf(master, b"Init Counter", &[a.to_le_bytes(), b.to_le_bytes()].concat())[..32]);
    out
}

fn prf(key: &[u8], label: &[u8], data: &[u8]) -> [u8; 48] {
    let mut out = [0; 48];
    for (i, part) in out.chunks_mut(20).enumerate() {
        part.copy_from_slice(&hmac(key, &[label, &[0], data, &[i as u8]])[..part.len()]);
    }
    out
}

// -------------------------------------------------------------------- AES

fn twice(a: u8) -> u8 {
    a << 1 ^ if a & 0x80 != 0 { 0x1B } else { 0 }
}

fn times(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = twice(a);
        b >>= 1;
    }
    r
}

/// The substitution and its inverse.
fn boxes() -> ([u8; 256], [u8; 256]) {
    let (mut s, mut inverse) = ([0; 256], [0; 256]);
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        p ^= twice(p); // times 3
        q ^= q << 1; // divided by 3
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        s[p as usize] = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
        if p == 1 {
            break;
        }
    }
    s[0] = 0x63;
    for (i, &v) in s.iter().enumerate() {
        inverse[v as usize] = i as u8;
    }
    (s, inverse)
}

/// AES-128, decryption only.
struct Aes {
    keys: [[u8; 16]; 11],
    inverse: [u8; 256],
}

impl Aes {
    fn new(key: &[u8]) -> Aes {
        let (s, inverse) = boxes();
        let mut w = [[0u8; 4]; 44];
        for (w, k) in w.iter_mut().zip(key.chunks_exact(4)) {
            w.copy_from_slice(k);
        }
        let mut round = 1;
        for i in 4..44 {
            let mut t = w[i - 1];
            if i % 4 == 0 {
                t = [t[1], t[2], t[3], t[0]].map(|b| s[b as usize]);
                t[0] ^= round;
                round = twice(round);
            }
            w[i] = core::array::from_fn(|j| w[i - 4][j] ^ t[j]);
        }
        Aes { keys: core::array::from_fn(|r| core::array::from_fn(|i| w[4 * r + i / 4][i % 4])), inverse }
    }

    fn decrypt(&self, block: [u8; 16]) -> [u8; 16] {
        let mix = |s: [u8; 16], k: &[u8; 16]| core::array::from_fn(|i| s[i] ^ k[i]);
        let mut s: [u8; 16] = mix(block, &self.keys[10]);
        for r in (0..10).rev() {
            s = core::array::from_fn(|i| self.inverse[s[(i + 16 - 4 * (i % 4)) % 16] as usize]);
            s = mix(s, &self.keys[r]);
            if r != 0 {
                s = core::array::from_fn(|i| {
                    let c = |j: usize| s[i / 4 * 4 + (i + j) % 4];
                    times(c(0), 14) ^ times(c(1), 11) ^ times(c(2), 13) ^ times(c(3), 9)
                });
            }
        }
        s
    }
}

/// Undoes AES key wrapping (RFC 3394); None if the key is wrong.
fn unwrap(key: &[u8], wrapped: &[u8]) -> Option<Vec<u8>> {
    let n = (wrapped.len() / 8).checked_sub(1).filter(|&n| n >= 1 && wrapped.len() % 8 == 0)?;
    let aes = Aes::new(key);
    let mut a: [u8; 8] = wrapped[..8].try_into().ok()?;
    let mut r = wrapped[8..].to_vec();
    for j in (0..6).rev() {
        for i in (1..=n).rev() {
            let t = u64::from_be_bytes(a) ^ (n * j + i) as u64;
            let mut block = [0; 16];
            block[..8].copy_from_slice(&t.to_be_bytes());
            block[8..].copy_from_slice(&r[8 * i - 8..8 * i]);
            let b = aes.decrypt(block);
            a.copy_from_slice(&b[..8]);
            r[8 * i - 8..8 * i].copy_from_slice(&b[8..]);
        }
    }
    (a == [0xA6; 8]).then_some(r)
}

// -------------------------------------------------------- the key exchange

/// What we ask for when joining a network: CCMP and a shared key.
pub const RSN: [u8; 22] = [0x30, 0x14, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 2, 0, 0];

pub struct Group {
    pub index: u8,
    pub key: [u8; 16],
    /// the counter its packets have reached
    pub counter: u64,
}

/// What is to be done after a message of the exchange: send `reply`, and
/// after that use the keys.
pub struct Step {
    pub reply: Vec<u8>,
    pub pairwise: Option<[u8; 16]>,
    pub group: Option<Group>,
}

/// Our side of the exchange. Messages are EAPOL packets (Ethernet type
/// 0x888E), without their Ethernet header.
pub struct Exchange {
    master: [u8; 32],
    ours: [u8; 6],
    theirs: [u8; 6],
    nonce: [u8; 32],
    /// check key, encryption key, the radio's key
    keys: Option<[u8; 48]>,
    /// the last message number answered
    replay: Option<u64>,
    /// the radio's key has been handed out
    installed: bool,
}

const PAIRWISE: u16 = 1 << 3;
const INSTALL: u16 = 1 << 6;
const ACK: u16 = 1 << 7;
const CHECKED: u16 = 1 << 8;
const SECURE: u16 = 1 << 9;
const ENCRYPTED: u16 = 1 << 12;

impl Exchange {
    pub fn new(master: [u8; 32], ours: [u8; 6], theirs: [u8; 6], nonce: [u8; 32]) -> Exchange {
        Exchange { master, ours, theirs, nonce, keys: None, replay: None, installed: false }
    }

    fn check(key: &[u8], message: &[u8]) -> [u8; 16] {
        let mut check = [0; 16];
        check.copy_from_slice(&hmac(key, &[&message[..81], &[0; 16], &message[97..]])[..16]);
        check
    }

    fn reply(&self, info: u16, replay: &[u8], nonce: &[u8; 32], data: &[u8]) -> Vec<u8> {
        let mut m = Vec::with_capacity(99 + data.len());
        m.extend_from_slice(&[1, 3]);
        m.extend_from_slice(&(95 + data.len() as u16).to_be_bytes());
        m.push(2);
        m.extend_from_slice(&info.to_be_bytes());
        m.extend_from_slice(&[0, 0]);
        m.extend_from_slice(replay);
        m.extend_from_slice(nonce);
        m.resize(97, 0);
        m.extend_from_slice(&(data.len() as u16).to_be_bytes());
        m.extend_from_slice(data);
        if let Some(keys) = &self.keys {
            let check = Self::check(&keys[..16], &m);
            m[81..97].copy_from_slice(&check);
        }
        m
    }

    /// Takes a message of the access point's.
    pub fn message(&mut self, m: &[u8]) -> Option<Step> {
        let body = u16::from_be_bytes([*m.get(2)?, *m.get(3)?]) as usize;
        let m = m.get(..4 + body)?;
        if m.len() < 99 || m[1] != 3 || m[4] != 2 {
            return None;
        }
        let info = u16::from_be_bytes([m[5], m[6]]);
        let replay = u64::from_be_bytes(m[9..17].try_into().ok()?);
        let data = m.get(99..99 + u16::from_be_bytes([m[97], m[98]]) as usize)?;
        // (2: HMAC-SHA1 and AES; messages to us ask for an answer)
        if info & 7 != 2 || info & ACK == 0 {
            return None;
        }
        if info & CHECKED == 0 {
            // the first of four: its random number, from which the keys follow
            if info & PAIRWISE == 0 || info & INSTALL != 0 {
                return None;
            }
            let theirs: [u8; 32] = m[17..49].try_into().ok()?;
            let mut all = Vec::with_capacity(76);
            all.extend_from_slice(&self.ours.min(self.theirs));
            all.extend_from_slice(&self.ours.max(self.theirs));
            all.extend_from_slice(&self.nonce.min(theirs));
            all.extend_from_slice(&self.nonce.max(theirs));
            self.keys = Some(prf(&self.master, b"Pairwise key expansion", &all));
            self.installed = false;
            let reply = self.reply(2 | PAIRWISE | CHECKED, &m[9..17], &self.nonce, &RSN);
            return Some(Step { reply, pairwise: None, group: None });
        }
        let keys = self.keys?;
        if Self::check(&keys[..16], m) != m[81..97] || self.replay.is_some_and(|r| replay <= r) {
            return None;
        }
        let data = if info & ENCRYPTED != 0 { unwrap(&keys[16..32], data)? } else { data.to_vec() };
        self.replay = Some(replay);
        let counter = m[65..71].iter().rev().fold(0, |c, &b| c << 8 | b as u64);
        let group = Self::group(&data, counter);
        if info & PAIRWISE != 0 {
            // the third of four (again, if our answer was lost: the key
            // must not be installed twice, which would reset its counters)
            let reply = self.reply(2 | PAIRWISE | CHECKED | SECURE, &m[9..17], &[0; 32], &[]);
            let first = !core::mem::replace(&mut self.installed, true);
            let pairwise = first.then(|| keys[32..].try_into().ok()).flatten();
            Some(Step { reply, pairwise, group: group.filter(|_| first) })
        } else {
            // a new group key
            let reply = self.reply(2 | CHECKED | SECURE, &m[9..17], &[0; 32], &[]);
            Some(Step { reply, pairwise: None, group })
        }
    }

    /// The group key among the data of a message.
    fn group(mut data: &[u8], counter: u64) -> Option<Group> {
        while let [kind, len, rest @ ..] = data {
            let len = *len as usize;
            if *kind == 0xDD && len == 22 && rest.get(..4)? == [0, 0x0F, 0xAC, 1] {
                return Some(Group { index: rest[4] & 3, key: rest.get(6..22)?.try_into().ok()?, counter });
            }
            data = rest.get(len..)?;
        }
        None
    }
}

// (run by `make test-host`)
#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn published_values() {
        assert_eq!(hmac(&[0x0B; 20], &[b"Hi There"]).to_vec(), hex("b617318655057264e28bc0b6fb378c8ef146be00"));
        assert_eq!(hmac(&[0xAA; 80], &[b"Test Using Larger Than Block-Size Key - Hash Key First"]).to_vec(), hex("aa4ae5e15272d00e95705637ce8a3b55ed402112"));
        assert_eq!(master_key(b"password", b"IEEE").to_vec(), hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"));
        assert_eq!(prf(&[0x0B; 20], b"prefix", b"Hi There")[..16].to_vec(), hex("bcd4c650b30b9684951829e0d75f9d54"));
        let block: [u8; 16] = hex("69c4e0d86a7b0430d8cdb78070b4c55a").try_into().unwrap();
        assert_eq!(Aes::new(&hex("000102030405060708090a0b0c0d0e0f")).decrypt(block).to_vec(), hex("00112233445566778899aabbccddeeff"));
        let wrapped = hex("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5");
        assert_eq!(unwrap(&hex("000102030405060708090A0B0C0D0E0F"), &wrapped), Some(hex("00112233445566778899AABBCCDDEEFF")));
        assert_eq!(unwrap(&[7; 16], &wrapped), None);
    }

    /// The access point's side.
    fn from_ap(info: u16, replay: u64, nonce: [u8; 32], data: &[u8], key: Option<&[u8]>) -> Vec<u8> {
        let mut m = vec![2, 3];
        m.extend((95 + data.len() as u16).to_be_bytes());
        m.push(2);
        m.extend(info.to_be_bytes());
        m.extend([0, 16]);
        m.extend(replay.to_be_bytes());
        m.extend(nonce);
        m.extend([0; 16]);
        m.extend([5, 1, 0, 0, 0, 0, 0, 0]); // counter
        m.resize(97, 0);
        m.extend((data.len() as u16).to_be_bytes());
        m.extend(data);
        if let Some(k) = key {
            let c = Exchange::check(k, &m);
            m[81..97].copy_from_slice(&c);
        }
        m
    }

    #[test]
    fn exchange() {
        let master = master_key(b"a password", b"a network");
        let (us, ap) = ([2, 0, 0, 0, 0, 1], [0xDC, 1, 2, 3, 4, 5]);
        let mut x = Exchange::new(master, us, ap, [9; 32]);
        let first = from_ap(0x8A, 1, [8; 32], &[], None);
        let s = x.message(&first).unwrap();
        assert!(s.pairwise.is_none() && s.group.is_none());
        assert_eq!(&s.reply[99..], RSN);
        // the access point's keys, from what it knows
        let mut all = us.min(ap).to_vec();
        all.extend(us.max(ap));
        all.extend([8; 32]);
        all.extend([9; 32]);
        let k = prf(&master, b"Pairwise key expansion", &all);
        assert_eq!(Exchange::check(&k[..16], &s.reply), s.reply[81..97]);
        assert_eq!(s.reply[17..49], [9; 32]);
        // the third message (its data not encrypted here)
        let mut data = RSN.to_vec();
        data.extend([0xDD, 22, 0, 0x0F, 0xAC, 1, 2, 0]);
        data.extend([0x33; 16]);
        let third = from_ap(0x3CA, 2, [8; 32], &data, Some(&k[..16]));
        let mut wrong = third.clone();
        wrong[90] ^= 1;
        assert!(x.message(&wrong).is_none());
        let s = x.message(&third).unwrap();
        assert_eq!(s.pairwise.unwrap(), k[32..48]);
        let g = s.group.unwrap();
        assert_eq!((g.index, g.key, g.counter), (2, [0x33; 16], 0x105));
        assert_eq!(s.reply[5..7], [3, 0x0A]);
        assert!(x.message(&third).is_none()); // played again
        // sent again with a new number: answered, the keys not installed again
        let again = from_ap(0x3CA, 3, [8; 32], &data, Some(&k[..16]));
        let s = x.message(&again).unwrap();
        assert!(s.pairwise.is_none() && s.group.is_none());
        // a new group key
        let s = x.message(&from_ap(0x382, 4, [0; 32], &data[22..], Some(&k[..16]))).unwrap();
        assert!(s.pairwise.is_none() && s.group.is_some());
        assert_eq!(s.reply[5..7], [3, 2]);
        // nonsense
        for n in 0..third.len() {
            let _ = x.message(&third[..n]);
        }
    }
}

// SPDX-License-Identifier: GPL-2.0-only
//! An app as one file, to pass on. It carries the app's program, never what
//! the app has kept (data/).
//!
//! A number is 4 bytes (little endian), a text its length and its bytes.
//!
//!   content: "TOMAPP1\0"; how many facts, and for each its key and value;
//!            how many files, and for each its path and contents
//!   the SHA-256 of the content: what identifies this very program
//!   how many seals, and for each its kind and its bytes
//!   the SHA-256 of everything before it, to find damage
//!
//! Keys and paths are in ascending order, so the same app always has the
//! same content. A seal is something said about the content by its SHA-256,
//! such as a signature; it can be added without changing the content.
//!
//! The seal that apps are signed with: "ml-dsa-87+ed25519", two public keys
//! and two signatures, by both, of the same: "tom-os app 2\0", the SHA-256
//! of the content, and both public keys. That is, the Ed25519 public key
//! (32 bytes), the ML-DSA-87 one (FIPS 204; 2592), the Ed25519 signature
//! (64) and the ML-DSA-87 one (4627, with the context "tom-os app"). Both
//! must be right. ML-DSA is there because a quantum computer could forge
//! Ed25519 signatures (and the NSA, CISA and the ONCD advised in December
//! 2026 to move off EdDSA); Ed25519 stays beside it while ML-DSA is new.
//! A key is known by the SHA-256 of both public keys.
//!
//! Older apps carry "ed25519" only: an Ed25519 public key (32 bytes) and its
//! signature (64) of "tom-os app\0" and the SHA-256 of the content. Those
//! are still checked and shown, as an old key; an app signed so is never
//! taken for one with a new key, so they cannot update each other.
//!
//! A signature shows that the app was packed with that key, which each
//! device makes for itself; not who that is (people compare the key's code
//! for that), and not that the app does no harm. The "author" fact is still
//! whatever the sender wrote.
//!
//! Facts: "name" (the folder), "title", "author", "version" (a number),
//! "id" (what a shop knows the app by), "share" ("no": not to be passed
//! on), "api" (the least API it needs). Others are kept and ignored, except
//! that one whose key begins with "!" must be understood.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::curve25519::{self, SigningKey};
use crate::keccak::shake256;
use crate::mldsa;
use crate::sha256::sha256;
use crate::vault;

/// What programs can rely on; raised when something is added for them.
pub const API: u32 = 1;
pub const MAX: usize = 600 << 10;
const FILES: usize = 64;
const BYTES: usize = 512 << 10;
const FACTS: usize = 32;
const SEALS: usize = 8;

/// Whether a text has nothing in it that changes how others are shown.
fn fine(text: &[u8], most: usize) -> bool {
    let ok = |s: &str| !s.chars().any(|c| c.is_control() || vault::is_invisible(c));
    text.len() <= most && core::str::from_utf8(text).is_ok_and(ok)
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Facts(pub BTreeMap<Vec<u8>, Vec<u8>>);

impl Facts {
    pub fn new(name: &[u8], title: &[u8], author: &[u8]) -> Facts {
        let mut f = Facts::default();
        f.set(b"name", name);
        f.set(b"title", title);
        f.set(b"author", author);
        f.set(b"version", b"1");
        f.set(b"api", b"1");
        f
    }
    pub fn set(&mut self, key: &[u8], value: &[u8]) {
        self.0.insert(key.to_vec(), value.to_vec());
    }
    pub fn get(&self, key: &[u8]) -> &[u8] {
        self.0.get(key).map_or(&[], |v| v)
    }
    fn number(&self, key: &[u8]) -> Option<u32> {
        match self.get(key) {
            b"" => Some(0),
            v if v.len() <= 9 && v.iter().all(u8::is_ascii_digit) => core::str::from_utf8(v).ok()?.parse().ok(),
            _ => None,
        }
    }
    /// May it be passed on?
    pub fn share(&self) -> bool {
        self.get(b"share") != b"no"
    }

    fn check(&self) -> Result<(), &'static str> {
        if self.0.len() > FACTS || self.0.iter().any(|(k, v)| !fine(k, 32) || !fine(v, 500)) {
            return Err("what it says about itself is not acceptable");
        }
        if self.0.keys().any(|k| k.first() == Some(&b'!')) || self.number(b"api").is_none_or(|n| n > API) {
            return Err("it needs a newer tom-os");
        }
        if !vault::valid_name(self.get(b"name")) {
            return Err("the name is not acceptable");
        }
        let id = self.get(b"id");
        let plain = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b':');
        if self.get(b"title").len() > 100 || self.get(b"author").len() > 100 || id.len() > 100 || !id.iter().all(plain) {
            return Err("what it says about itself is not acceptable");
        }
        if self.number(b"version").is_none() || !matches!(self.get(b"share"), b"" | b"yes" | b"no") {
            return Err("what it says about itself is not acceptable");
        }
        Ok(())
    }

    fn put(&self, out: &mut Vec<u8>) {
        put_number(out, self.0.len());
        for (k, v) in &self.0 {
            put(out, k);
            put(out, v);
        }
    }

    fn take(b: &mut &[u8]) -> Option<Facts> {
        let pairs = take_pairs(b, FACTS)?;
        pairs.is_sorted_by(|a, b| a.0 < b.0).then(|| Facts(pairs.into_iter().collect()))
    }
}

pub type Pair = (Vec<u8>, Vec<u8>);

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Package {
    pub facts: Facts,
    /// paths within the app's folder, and contents; ascending
    pub files: Vec<Pair>,
    /// kinds and bytes
    pub seals: Vec<Pair>,
}

fn put_number(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&(n as u32).to_le_bytes());
}

fn put(out: &mut Vec<u8>, text: &[u8]) {
    put_number(out, text.len());
    out.extend_from_slice(text);
}

fn put_pairs(out: &mut Vec<u8>, pairs: &[Pair]) {
    put_number(out, pairs.len());
    for (a, b) in pairs {
        put(out, a);
        put(out, b);
    }
}

fn number(b: &mut &[u8]) -> Option<usize> {
    let (n, rest) = b.split_first_chunk::<4>()?;
    *b = rest;
    Some(u32::from_le_bytes(*n) as usize)
}

fn text<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = number(b)?;
    let t = b.get(..n)?;
    *b = &b[n..];
    Some(t)
}

fn take_pairs(b: &mut &[u8], most: usize) -> Option<Vec<Pair>> {
    let n = number(b).filter(|&n| n <= most)?;
    (0..n).map(|_| Some((text(b)?.to_vec(), text(b)?.to_vec()))).collect()
}

impl Package {
    /// Why it is not acceptable, if it is not.
    fn check(&self) -> Result<(), &'static str> {
        self.facts.check()?;
        if self.files.len() > FILES || self.files.iter().map(|f| f.1.len()).sum::<usize>() > BYTES {
            return Err("it is too big");
        }
        if self.seals.len() > SEALS || self.seals.iter().any(|s| !fine(&s.0, 32) || s.1.len() > 8000) {
            return Err("its seals are not acceptable");
        }
        if !self.files.is_sorted_by(|a, b| a.0 < b.0) {
            return Err("its files are not in order");
        }
        for (path, _) in &self.files {
            if path.len() > 120 || vault::plain(path) != Some(&path[..]) {
                return Err("a file's name is not acceptable");
            }
            // (a file that is also a folder)
            let folder = [&path[..], b"/"].concat();
            if self.files.iter().any(|f| f.0.starts_with(&folder)) {
                return Err("a file's name is not acceptable");
            }
        }
        if !self.files.iter().any(|f| f.0 == b"main.lua") {
            return Err("it has no main.lua");
        }
        Ok(())
    }

    fn content(&self) -> Vec<u8> {
        let mut out = b"TOMAPP1\0".to_vec();
        self.facts.put(&mut out);
        put_pairs(&mut out, &self.files);
        out
    }

    /// What identifies the program.
    pub fn digest(&self) -> [u8; 32] {
        sha256(&self.content())
    }

    pub fn pack(&self) -> Result<Vec<u8>, &'static str> {
        self.check()?;
        let mut out = self.content();
        let digest = sha256(&out);
        out.extend_from_slice(&digest);
        put_pairs(&mut out, &self.seals);
        let check = sha256(&out);
        out.extend_from_slice(&check);
        Ok(out)
    }

    pub fn unpack(bytes: &[u8]) -> Result<Package, &'static str> {
        if bytes.len() > MAX {
            return Err("it is too big");
        }
        let damaged = "it is damaged";
        let (body, sum) = bytes.split_last_chunk::<32>().ok_or(damaged)?;
        let mut b = body.strip_prefix(b"TOMAPP1\0").ok_or("it is not an app")?;
        if sha256(body) != *sum {
            return Err(damaged);
        }
        let mut parse = || {
            let (facts, files) = (Facts::take(&mut b)?, take_pairs(&mut b, FILES)?);
            let digest = b.split_off(..32)?;
            let seals = take_pairs(&mut b, SEALS)?;
            let p = Package { facts, files, seals };
            (b.is_empty() && p.digest() == digest).then_some(p)
        };
        let p = parse().ok_or(damaged)?;
        p.check()?;
        Ok(p)
    }
}

/// The seal apps are signed with now.
pub const SIGNATURE: &[u8] = b"ml-dsa-87+ed25519";
/// The seal of older apps: Ed25519 alone.
pub const OLD_SIGNATURE: &[u8] = b"ed25519";
const CONTEXT: &[u8] = b"tom-os app";
const HYBRID: usize = 32 + mldsa::PUBLIC + 64 + mldsa::SIGNATURE;

/// Who packed it, as far as the seals show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signer {
    None,
    /// ML-DSA-87 and Ed25519; what both public keys hash to
    Key([u8; 32]),
    /// Ed25519 alone (older apps): its public key
    Old([u8; 32]),
    /// a signature that is not right: something was changed
    Wrong,
}

/// A device's key for signing apps: an Ed25519 key and an ML-DSA-87 key,
/// both made from one seed.
pub struct AppKey {
    ed: SigningKey,
    public: Vec<u8>,
    secret: Vec<u8>,
}

impl AppKey {
    pub fn from_seed(seed: &[u8; 32]) -> AppKey {
        // (the Ed25519 key is the one older versions made from this seed)
        let (public, secret) = mldsa::key_pair(&shake256::<32>(&[b"tom-os ml-dsa\0", seed]));
        AppKey { ed: SigningKey::from_seed(seed), public, secret }
    }

    /// What the key is known by.
    pub fn id(&self) -> [u8; 32] {
        key_id(&self.ed.public, &self.public)
    }
}

fn key_id(ed: &[u8; 32], ml: &[u8]) -> [u8; 32] {
    sha256(&[&b"tom-os key 2\0"[..], ed, ml].concat())
}

fn signed(digest: &[u8; 32]) -> Vec<u8> {
    [&b"tom-os app\0"[..], digest].concat()
}

fn signed_hybrid(digest: &[u8; 32], ed: &[u8; 32], ml: &[u8]) -> Vec<u8> {
    [&b"tom-os app 2\0"[..], digest, ed, ml].concat()
}

fn check_hybrid(digest: &[u8; 32], value: &[u8]) -> Option<[u8; 32]> {
    if value.len() != HYBRID {
        return None;
    }
    let (ed, rest) = value.split_first_chunk::<32>()?;
    let (ml, rest) = rest.split_at(mldsa::PUBLIC);
    let (ed_sig, ml_sig) = rest.split_first_chunk::<64>()?;
    let message = signed_hybrid(digest, ed, ml);
    (curve25519::verify(ed, &message, ed_sig) && mldsa::verify(ml, CONTEXT, &message, ml_sig)).then(|| key_id(ed, ml))
}

fn check_old(digest: &[u8; 32], value: &[u8]) -> Option<[u8; 32]> {
    let key: [u8; 32] = value.get(..32)?.try_into().ok()?;
    let sig: [u8; 64] = value.get(32..)?.try_into().ok()?;
    curve25519::verify(&key, &signed(digest), &sig).then_some(key)
}

/// Who signed the content with this digest, as the seals say. Any
/// signature that is not right spoils it; a new one counts before an old.
pub fn signer(digest: &[u8; 32], seals: &[Pair]) -> Signer {
    let (mut new, mut old) = (None, None);
    for (kind, value) in seals {
        if kind == SIGNATURE {
            let Some(id) = check_hybrid(digest, value) else { return Signer::Wrong };
            new = new.or(Some(id));
        } else if kind == OLD_SIGNATURE {
            let Some(key) = check_old(digest, value) else { return Signer::Wrong };
            old = old.or(Some(key));
        }
    }
    match (new, old) {
        (Some(id), _) => Signer::Key(id),
        (None, Some(key)) => Signer::Old(key),
        (None, None) => Signer::None,
    }
}

/// The code of a public key, to compare: 100 bits, as 20 letters.
pub fn key_code(public: &[u8; 32]) -> String {
    const LETTERS: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz023456789";
    let h = sha256(&[&b"tom-os key\0"[..], public].concat());
    let mut out = String::new();
    for i in 0..20 {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        let bit = 5 * i;
        let pair = u16::from_be_bytes([h[bit / 8], h[bit / 8 + 1]]);
        out.push(LETTERS[(pair >> (11 - bit % 8)) as usize & 31] as char);
    }
    out
}

impl Package {
    /// Signs it with the key, in place of other signatures (also old ones).
    /// The ML-DSA signature is the deterministic kind.
    pub fn sign(&mut self, key: &AppKey) {
        let digest = self.digest();
        self.seals.retain(|s| s.0 != SIGNATURE && s.0 != OLD_SIGNATURE);
        let message = signed_hybrid(&digest, &key.ed.public, &key.public);
        let ml_sig = mldsa::sign(&key.secret, CONTEXT, &message, &[0; 32]);
        let seal = [&key.ed.public[..], &key.public, &key.ed.sign(&message), &ml_sig].concat();
        self.seals.push((SIGNATURE.to_vec(), seal));
    }

    pub fn signer(&self) -> Signer {
        signer(&self.digest(), &self.seals)
    }

    /// The version it says it is (0 if none).
    pub fn version(&self) -> u32 {
        self.facts.number(b"version").unwrap_or(0)
    }
}

/// What is remembered about an app that came from somebody else. It is kept
/// apart from files: neither apps nor the model can change it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Origin {
    pub digest: [u8; 32],
    pub facts: Facts,
    pub seals: Vec<Pair>,
    /// its program is not what came any more
    pub changed: bool,
}

impl Origin {
    pub fn of(p: &Package) -> Origin {
        Origin { digest: p.digest(), facts: p.facts.clone(), seals: p.seals.clone(), changed: false }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = [&[1, self.changed as u8], &self.digest[..]].concat();
        self.facts.put(&mut out);
        put_pairs(&mut out, &self.seals);
        out
    }

    pub fn decode(b: &[u8]) -> Option<Origin> {
        let (&[1, changed], rest) = b.split_first_chunk::<2>()? else { return None };
        let (digest, mut rest) = rest.split_first_chunk::<32>()?;
        let (facts, seals) = (Facts::take(&mut rest)?, take_pairs(&mut rest, SEALS)?);
        rest.is_empty().then_some(Origin { digest: *digest, facts, seals, changed: changed != 0 })
    }

    pub fn author(&self) -> String {
        String::from_utf8_lossy(self.facts.get(b"author")).into_owned()
    }

    pub fn signer(&self) -> Signer {
        signer(&self.digest, &self.seals)
    }

    pub fn version(&self) -> u32 {
        self.facts.number(b"version").unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Package {
        Package {
            facts: Facts::new(b"snake", "へび".as_bytes(), "トム".as_bytes()),
            files: vec![(b"lib/a.lua".to_vec(), vec![0, 255, 10]), (b"main.lua".to_vec(), b"print(1)".to_vec())],
            seals: vec![],
        }
    }

    fn with(key: &str, value: &str) -> Package {
        let mut p = some();
        p.facts.set(key.as_bytes(), value.as_bytes());
        p
    }

    /// What somebody else's program might write: no checks but the sums.
    fn forged(p: &Package) -> Vec<u8> {
        let mut out = p.content();
        let digest = sha256(&out);
        out.extend_from_slice(&digest);
        put_pairs(&mut out, &p.seals);
        let sum = sha256(&out);
        out.extend_from_slice(&sum);
        out
    }

    /// How older versions signed.
    fn sign_old(p: &mut Package, key: &SigningKey) {
        let digest = p.digest();
        p.seals.push((OLD_SIGNATURE.to_vec(), [&key.public[..], &key.sign(&signed(&digest))].concat()));
    }

    #[test]
    fn old_signatures() {
        let key = SigningKey::from_seed(&[1; 32]);
        let mut p = some();
        sign_old(&mut p, &key);
        let back = Package::unpack(&p.pack().unwrap()).unwrap();
        assert_eq!(back.signer(), Signer::Old(key.public));
        let mut changed = back.clone();
        changed.files[1].1.push(b' ');
        assert_eq!(changed.signer(), Signer::Wrong);
        // signing again puts the new seal in place of the old one
        let new = AppKey::from_seed(&[1; 32]);
        let mut again = back.clone();
        again.sign(&new);
        assert_eq!(again.seals.len(), 1);
        assert_eq!(again.signer(), Signer::Key(new.id()));
        // with both, the new one counts; a wrong old one still spoils it
        sign_old(&mut again, &key);
        assert_eq!(again.signer(), Signer::Key(new.id()));
        again.seals[1].1[40] ^= 1;
        assert_eq!(again.signer(), Signer::Wrong);
    }

    #[test]
    fn signatures() {
        let key = AppKey::from_seed(&[1; 32]);
        assert_eq!(key.public.len(), mldsa::PUBLIC);
        let mut p = some();
        assert_eq!(p.signer(), Signer::None);
        p.sign(&key);
        p.sign(&key); // once only
        assert_eq!(p.seals.len(), 1);
        assert_eq!(p.seals[0].1.len(), HYBRID);
        let back = Package::unpack(&p.pack().unwrap()).unwrap();
        assert_eq!(back.signer(), Signer::Key(key.id()));
        assert_eq!(Origin::of(&back).signer(), Signer::Key(key.id()));
        assert_eq!(Origin::decode(&Origin::of(&back).encode()).unwrap().signer(), Signer::Key(key.id()));
        // a changed program, with the old signature
        let mut changed = back.clone();
        changed.files[1].1.push(b' ');
        assert_eq!(changed.signer(), Signer::Wrong);
        let mut changed = back.clone();
        changed.facts.set(b"author", b"somebody else");
        assert_eq!(changed.signer(), Signer::Wrong);
        // another key in place of either of the signer's, either signature
        // broken, or a short seal
        let other = AppKey::from_seed(&[2; 32]);
        let mut swapped = back.clone();
        swapped.seals[0].1[..32].copy_from_slice(&other.ed.public);
        assert_eq!(swapped.signer(), Signer::Wrong);
        let mut swapped = back.clone();
        swapped.seals[0].1[32..32 + mldsa::PUBLIC].copy_from_slice(&other.public);
        assert_eq!(swapped.signer(), Signer::Wrong);
        for at in [32 + mldsa::PUBLIC + 5, HYBRID - 200] {
            let mut broken = back.clone();
            broken.seals[0].1[at] ^= 1;
            assert_eq!(broken.signer(), Signer::Wrong, "{at}");
        }
        let mut short = back.clone();
        short.seals[0].1.pop();
        assert_eq!(short.signer(), Signer::Wrong);
        // Ed25519 alone, from the same seal, is not enough to pass for it
        let mut stripped = back.clone();
        let v = &stripped.seals[0].1;
        let ed_only = [&v[..32], &v[32 + mldsa::PUBLIC..32 + mldsa::PUBLIC + 64]].concat();
        stripped.seals[0] = (OLD_SIGNATURE.to_vec(), ed_only);
        assert_eq!(stripped.signer(), Signer::Wrong);
        // a second signature that is not right spoils it
        let mut two = back.clone();
        two.seals.push((SIGNATURE.to_vec(), vec![0; HYBRID]));
        assert_eq!(two.signer(), Signer::Wrong);
        // other kinds are not looked at
        let mut odd = back.clone();
        odd.seals.push((b"other".to_vec(), vec![0; 5]));
        assert_eq!(odd.signer(), Signer::Key(key.id()));
    }

    #[test]
    fn key_codes() {
        let a = key_code(&[1; 32]);
        assert_eq!(a.len(), 24);
        assert_eq!(a.matches('-').count(), 4);
        assert_ne!(a, key_code(&[2; 32]));
        assert_eq!(a, key_code(&[1; 32]));
    }

    #[test]
    fn there_and_back() {
        let mut p = with("share", "no");
        assert_eq!(Package::unpack(&p.pack().unwrap()).unwrap(), p);
        assert!(!p.facts.share() && some().facts.share());
        // a seal does not change what the program is
        let before = p.digest();
        p.seals.push((b"publisher".to_vec(), vec![1; 64]));
        assert_eq!(p.digest(), before);
        assert_eq!(Package::unpack(&p.pack().unwrap()).unwrap(), p);
        let o = Origin::of(&p);
        assert_eq!(Origin::decode(&o.encode()).unwrap(), o);
        assert!(Origin::decode(b"").is_none());
    }

    #[test]
    fn facts() {
        assert!(Package::unpack(&with("later", "something").pack().unwrap()).is_ok());
        for (key, value) in [
            ("!pay", "x"), ("api", "2"), ("api", "x"), ("version", "-1"), ("version", "9999999999"), ("share", "maybe"),
            ("id", "a b"), ("id", "é"), ("title", "a\nb"), ("author", "\u{202e}x"), ("author", "a\x1b[31m"),
            ("name", ""), ("name", ".."), ("name", "a/b"), ("name", "A"), ("k\n", "v"), ("title", &"x".repeat(101)),
        ] {
            assert!(with(key, value).pack().is_err(), "{key} {value:?}");
            assert!(Package::unpack(&forged(&with(key, value))).is_err(), "{key} {value:?}");
        }
    }

    #[test]
    fn damaged() {
        let mut p = some();
        p.seals.push((b"s".to_vec(), b"t".to_vec()));
        let good = p.pack().unwrap();
        for i in 0..good.len() {
            assert!(Package::unpack(&good[..i]).is_err());
            let mut bad = good.clone();
            bad[i] ^= 1;
            assert!(Package::unpack(&bad).is_err());
        }
        assert!(Package::unpack(&[&good[..], b"x"].concat()).is_err());
    }

    #[test]
    fn hostile() {
        for path in ["../x", "/x", "a/../b", "", "main.lua", "main.lua/x", "a\x1bb", "data//x", "./x", "a/./b"] {
            let mut p = some();
            p.files.push((path.as_bytes().to_vec(), vec![]));
            p.files.sort();
            assert!(p.pack().is_err(), "{path:?}");
            assert!(Package::unpack(&forged(&p)).is_err(), "{path:?}");
        }
        let mut p = some();
        p.files.reverse();
        assert!(Package::unpack(&forged(&p)).is_err());
        assert!(Package { files: vec![], ..some() }.pack().is_err());
        let big = vec![(b"main.lua".to_vec(), vec![0; BYTES + 1])];
        assert!(Package { files: big, ..some() }.pack().is_err());
        assert!(Package { seals: vec![(b"x".to_vec(), vec![]); 9], ..some() }.pack().is_err());
    }

    #[test]
    fn noise() {
        let mut p = some();
        p.seals.push((b"s".to_vec(), b"t".to_vec()));
        let good = p.pack().unwrap();
        let body = &good[..good.len() - 32];
        let mut x = 1u64;
        let mut next = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as usize
        };
        for _ in 0..20_000 {
            let mut b = body.to_vec();
            for _ in 0..next() % 6 + 1 {
                let at = 8 + next() % (b.len() - 8);
                b[at] = next() as u8;
            }
            b.truncate(8 + next() % (b.len() - 7));
            let _ = Origin::decode(&b);
            let sum = sha256(&b);
            b.extend_from_slice(&sum);
            let _ = Package::unpack(&b).map(|p| p.check().unwrap());
        }
    }
}

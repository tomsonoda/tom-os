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
//! The one kind of seal that is checked: "ed25519", an Ed25519 public key
//! (32 bytes) and its signature (64) of "tom-os app\0" and the SHA-256 of
//! the content. It shows that the app was packed with that key, which each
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

use crate::curve25519::{SigningKey, verify};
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
        if self.seals.len() > SEALS || self.seals.iter().any(|s| !fine(&s.0, 32) || s.1.len() > 2000) {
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

pub const SIGNATURE: &[u8] = b"ed25519";

/// Who packed it, as far as the seals show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signer {
    None,
    Key([u8; 32]),
    /// a signature that is not right: something was changed
    Wrong,
}

fn signed(digest: &[u8; 32]) -> Vec<u8> {
    [&b"tom-os app\0"[..], digest].concat()
}

/// Who signed the content with this digest, as the seals say.
pub fn signer(digest: &[u8; 32], seals: &[Pair]) -> Signer {
    let mut found = Signer::None;
    for (_, value) in seals.iter().filter(|s| s.0 == SIGNATURE) {
        let key: Option<[u8; 32]> = value.get(..32).and_then(|k| k.try_into().ok());
        let sig: Option<[u8; 64]> = value.get(32..).and_then(|s| s.try_into().ok());
        match (key, sig) {
            (Some(key), Some(sig)) if verify(&key, &signed(digest), &sig) => {
                if found == Signer::None {
                    found = Signer::Key(key);
                }
            }
            _ => return Signer::Wrong,
        }
    }
    found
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
    /// Signs it with the key, in place of other signatures.
    pub fn sign(&mut self, key: &SigningKey) {
        let digest = self.digest();
        self.seals.retain(|s| s.0 != SIGNATURE);
        self.seals.push((SIGNATURE.to_vec(), [&key.public[..], &key.sign(&signed(&digest))].concat()));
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

    #[test]
    fn signatures() {
        let key = SigningKey::from_seed(&[1; 32]);
        let mut p = some();
        assert_eq!(p.signer(), Signer::None);
        p.sign(&key);
        p.sign(&key); // once only
        assert_eq!(p.seals.len(), 1);
        let back = Package::unpack(&p.pack().unwrap()).unwrap();
        assert_eq!(back.signer(), Signer::Key(key.public));
        assert_eq!(Origin::of(&back).signer(), Signer::Key(key.public));
        // a changed program, with the old signature
        let mut changed = back.clone();
        changed.files[1].1.push(b' ');
        assert_eq!(changed.signer(), Signer::Wrong);
        let mut changed = back.clone();
        changed.facts.set(b"author", b"somebody else");
        assert_eq!(changed.signer(), Signer::Wrong);
        // another key in place of the signer's, or a broken seal
        let mut other = back.clone();
        other.seals[0].1[..32].copy_from_slice(&SigningKey::from_seed(&[2; 32]).public);
        assert_eq!(other.signer(), Signer::Wrong);
        let mut short = back.clone();
        short.seals[0].1.pop();
        assert_eq!(short.signer(), Signer::Wrong);
        // a second signature that is not right spoils it
        let mut two = back.clone();
        two.seals.push((SIGNATURE.to_vec(), vec![0; 96]));
        assert_eq!(two.signer(), Signer::Wrong);
        // other kinds are not looked at
        let mut odd = back.clone();
        odd.seals.push((b"other".to_vec(), vec![0; 5]));
        assert_eq!(odd.signer(), Signer::Key(key.public));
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

// SPDX-License-Identifier: GPL-2.0-only
//! An app as one file, to pass on. It carries the app's program, never what
//! the app has kept (data/).
//!
//!   "TOMAPP1\0", then texts and numbers: a number is 4 bytes (little
//!   endian), a text its length and its bytes.
//!   name, author, how many files; for each file its path and its contents;
//!   then the SHA-256 of everything before it.
//!
//! The check value finds damage and tells packages apart. It does not say
//! who made one: the author is whatever the sender wrote.

use alloc::vec::Vec;

use crate::sha256::sha256;
use crate::vault;

pub const MAX: usize = 600 << 10;
const FILES: usize = 64;
const BYTES: usize = 512 << 10;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Package {
    pub name: Vec<u8>,
    pub author: Vec<u8>,
    /// paths within the app's folder, and contents
    pub files: Vec<(Vec<u8>, Vec<u8>)>,
}

fn put(out: &mut Vec<u8>, text: &[u8]) {
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text);
}

/// Why it is not acceptable, if it is not.
fn check(p: &Package) -> Result<(), &'static str> {
    if !vault::valid_name(&p.name) {
        return Err("the name is not acceptable");
    }
    let author = core::str::from_utf8(&p.author).map_err(|_| "the author is not text")?;
    if author.len() > 64 || author.chars().any(|c| c.is_control() || vault::is_invisible(c)) {
        return Err("the author is not acceptable");
    }
    if p.files.len() > FILES || p.files.iter().map(|f| f.1.len()).sum::<usize>() > BYTES {
        return Err("it is too big");
    }
    for (i, (path, _)) in p.files.iter().enumerate() {
        if path.len() > 120 || vault::plain(path) != Some(&path[..]) {
            return Err("a file's name is not acceptable");
        }
        // (a file twice, or a file that is also a folder)
        let clash = |q: &[u8]| q == &path[..] || q.strip_prefix(&path[..]).is_some_and(|r| r.first() == Some(&b'/'));
        if p.files.iter().enumerate().any(|(j, f)| i != j && clash(&f.0)) {
            return Err("two files have the same name");
        }
    }
    if !p.files.iter().any(|f| f.0 == b"main.lua") {
        return Err("it has no main.lua");
    }
    Ok(())
}

pub fn pack(p: &Package) -> Result<Vec<u8>, &'static str> {
    check(p)?;
    let mut out = b"TOMAPP1\0".to_vec();
    put(&mut out, &p.name);
    put(&mut out, &p.author);
    out.extend_from_slice(&(p.files.len() as u32).to_le_bytes());
    for (path, data) in &p.files {
        put(&mut out, path);
        put(&mut out, data);
    }
    let check = sha256(&out);
    out.extend_from_slice(&check);
    Ok(out)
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
        let (name, author, count) = (text(&mut b)?.to_vec(), text(&mut b)?.to_vec(), number(&mut b)?);
        let mut files = Vec::new();
        for _ in 0..count.min(FILES + 1) {
            files.push((text(&mut b)?.to_vec(), text(&mut b)?.to_vec()));
        }
        b.is_empty().then_some(Package { name, author, files })
    };
    let p = parse().ok_or(damaged)?;
    check(&p)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Package {
        Package {
            name: b"snake".to_vec(),
            author: "トム".as_bytes().to_vec(),
            files: vec![(b"main.lua".to_vec(), b"print(1)".to_vec()), (b"lib/a.lua".to_vec(), vec![0, 255, 10])],
        }
    }

    /// What an attacker can do: any contents, with a check value that fits.
    fn signed(mut body: Vec<u8>) -> Vec<u8> {
        let sum = sha256(&body);
        body.extend_from_slice(&sum);
        body
    }

    #[test]
    fn there_and_back() {
        assert_eq!(unpack(&pack(&some()).unwrap()).unwrap(), some());
    }

    #[test]
    fn damaged() {
        let good = pack(&some()).unwrap();
        for i in 0..good.len() {
            assert!(unpack(&good[..i]).is_err());
            let mut bad = good.clone();
            bad[i] ^= 1;
            assert!(unpack(&bad).is_err());
        }
        assert!(unpack(&[&good[..], b"x"].concat()).is_err());
    }

    #[test]
    fn hostile() {
        for path in ["../x", "/x", "a/../b", "", "main.lua", "main.lua/x", "a\x1bb", "data//x", "./x", "a/./b"] {
            let mut p = some();
            p.files.push((path.as_bytes().to_vec(), vec![]));
            assert!(pack(&p).is_err(), "{path:?}");
            // written by somebody else's program
            let mut body = b"TOMAPP1\0".to_vec();
            put(&mut body, &p.name);
            put(&mut body, &p.author);
            body.extend_from_slice(&(p.files.len() as u32).to_le_bytes());
            for (path, data) in &p.files {
                put(&mut body, path);
                put(&mut body, data);
            }
            assert!(unpack(&signed(body)).is_err(), "{path:?}");
        }
        for name in ["", "..", "a/b", "A", "x\n"] {
            let p = Package { name: name.as_bytes().to_vec(), ..some() };
            assert!(pack(&p).is_err());
        }
        for author in ["a\nb", "a\x1b[31m", "\u{202e}x"] {
            let p = Package { author: author.as_bytes().to_vec(), ..some() };
            assert!(pack(&p).is_err());
        }
        assert!(pack(&Package { files: vec![], ..some() }).is_err());
        let big = vec![(b"main.lua".to_vec(), vec![0; BYTES + 1])];
        assert!(pack(&Package { files: big, ..some() }).is_err());
    }

    #[test]
    fn noise() {
        let good = pack(&some()).unwrap();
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
            let _ = unpack(&signed(b)).map(|p| check(&p).unwrap());
        }
    }
}

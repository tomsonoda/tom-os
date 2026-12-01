// SPDX-License-Identifier: GPL-2.0-only
//! Keeping things on a disk: everything is written at once, alternately to
//! two places, so that there is always a complete copy even if the power
//! goes while one is being written. No access to hardware.
//!
//! Block 0 says that the area is ours. Then two slots, each with a block
//! that describes its contents (number, length, check values), written
//! after them.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub const BLOCK: usize = 4096;

/// An area of a disk that may be used for this.
pub trait Disk {
    fn blocks(&self) -> usize;
    /// Reads whole blocks.
    fn read(&mut self, at: usize, data: &mut [u8]) -> Result<(), String>;
    /// Writes whole blocks.
    fn write(&mut self, at: usize, data: &[u8]) -> Result<(), String>;
    /// Returns when what has been written will last.
    fn flush(&mut self) -> Result<(), String>;
}

/// One thing that is kept: its kind, name and contents.
pub type Record = (u8, Vec<u8>, Vec<u8>);

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 };
        }
        c
    })
}

pub fn encode(records: &[Record]) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, name, data) in records {
        out.push(*kind);
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
    }
    out
}

fn decode(mut data: &[u8]) -> Option<Vec<Record>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let size = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
        let (name, len) = (size(1)?, size(5)?);
        let rest = &data[9..];
        out.push((data[0], rest.get(..name)?.to_vec(), rest.get(name..name.checked_add(len)?)?.to_vec()));
        data = &rest[name + len..];
    }
    Some(out)
}

fn number(b: &[u8], at: usize) -> u64 {
    b[at..at + 8].iter().rev().fold(0, |v, &x| v << 8 | x as u64)
}

pub struct Area<D> {
    disk: D,
    /// the newest copy's number, and the slot it is in
    newest: u64,
    slot: usize,
    /// its length
    pub used: usize,
}

fn superblock(blocks: usize) -> Vec<u8> {
    let mut b = b"TOMSTORE".to_vec();
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&(blocks as u64).to_le_bytes());
    b.resize(BLOCK, 0);
    b
}

impl<D: Disk> Area<D> {
    /// Opens the area; returns what is kept in it. An area that is not ours
    /// yet becomes it only if all of it is blank.
    pub fn open(mut disk: D) -> Result<(Area<D>, Vec<Record>), String> {
        let blocks = disk.blocks();
        let ours = superblock(blocks);
        let mut b = vec![0; BLOCK];
        disk.read(0, &mut b)?;
        if b != ours {
            let mut piece = vec![0; 16 * BLOCK];
            let mut at = 0;
            while at < blocks {
                let n = (blocks - at).min(16);
                disk.read(at, &mut piece[..n * BLOCK])?;
                if piece[..n * BLOCK].iter().any(|&b| b != 0) {
                    return Err(String::from("the place for it is not empty, and not ours"));
                }
                at += n;
            }
            disk.write(0, &ours)?;
            disk.flush()?;
            disk.read(0, &mut b)?;
            if b != ours {
                return Err(String::from("what was written does not come back"));
            }
        }
        let mut area = Area { disk, newest: 0, slot: 1, used: 0 };
        let mut best = None;
        let mut wrong = false;
        let mut candidates = Vec::new();
        for slot in 0..2 {
            area.disk.read(area.start(slot), &mut b)?;
            if b.iter().all(|&b| b == 0) {
                continue;
            }
            let valid = b[..8] == *b"TOMCOPY1" && crc32(&b[..28]).to_le_bytes() == b[28..32];
            let len = number(&b, 16) as usize;
            if valid && len <= area.capacity() {
                candidates.push((number(&b, 8), slot, len, [b[24], b[25], b[26], b[27]]));
            } else {
                wrong = true;
            }
        }
        candidates.sort_by_key(|c| core::cmp::Reverse(c.0));
        for (n, slot, len, check) in candidates {
            let mut data = vec![0; len.next_multiple_of(BLOCK)];
            area.disk.read(area.start(slot) + 1, &mut data)?;
            data.truncate(len);
            match decode(&data).filter(|_| crc32(&data).to_le_bytes() == check) {
                Some(records) => {
                    best = Some((n, slot, len, records));
                    break;
                }
                None => wrong = true,
            }
        }
        match best {
            Some((n, slot, len, records)) => {
                (area.newest, area.slot, area.used) = (n, slot, len);
                Ok((area, records))
            }
            // (something was kept, but cannot be read: do not write over it)
            None if wrong => Err(String::from("what is kept there is damaged")),
            None => Ok((area, Vec::new())),
        }
    }

    fn slot_blocks(&self) -> usize {
        (self.disk.blocks() - 1) / 2
    }

    fn start(&self, slot: usize) -> usize {
        1 + slot * self.slot_blocks()
    }

    /// How many bytes can be kept.
    pub fn capacity(&self) -> usize {
        (self.slot_blocks() - 1) * BLOCK
    }

    /// Keeps `data` (encoded records) in place of what was kept.
    pub fn save(&mut self, data: &[u8]) -> Result<(), String> {
        if data.len() > self.capacity() {
            return Err(String::from("too much to keep"));
        }
        let (slot, n) = (1 - self.slot, self.newest + 1);
        let start = self.start(slot);
        let mut padded = data.to_vec();
        padded.resize(data.len().next_multiple_of(BLOCK), 0);
        if !padded.is_empty() {
            self.disk.write(start + 1, &padded)?;
        }
        self.disk.flush()?;
        let mut head = b"TOMCOPY1".to_vec();
        head.extend_from_slice(&n.to_le_bytes());
        head.extend_from_slice(&(data.len() as u64).to_le_bytes());
        head.extend_from_slice(&crc32(data).to_le_bytes());
        head.extend_from_slice(&crc32(&head).to_le_bytes());
        head.resize(BLOCK, 0);
        self.disk.write(start, &head)?;
        self.disk.flush()?;
        (self.newest, self.slot, self.used) = (n, slot, data.len());
        Ok(())
    }

    /// Overwrites everything that earlier copies left behind.
    pub fn scrub(&mut self) -> Result<(), String> {
        let rest = 1 + self.used.div_ceil(BLOCK);
        let room = self.slot_blocks();
        self.clear(self.start(1 - self.slot), room)?;
        self.clear(self.start(self.slot) + rest, room - rest)?;
        self.disk.flush()
    }

    fn clear(&mut self, at: usize, blocks: usize) -> Result<(), String> {
        let zeros = vec![0; 16 * BLOCK];
        for done in (0..blocks).step_by(16) {
            self.disk.write(at + done, &zeros[..(blocks - done).min(16) * BLOCK])?;
        }
        Ok(())
    }
}

// (run by `make test-host`)
#[cfg(test)]
mod tests {
    use super::*;

    /// A disk whose power goes after a number of block writes.
    struct Fake<'a> {
        data: &'a mut Vec<u8>,
        left: usize,
    }

    impl Disk for Fake<'_> {
        fn blocks(&self) -> usize {
            self.data.len() / BLOCK
        }
        fn read(&mut self, at: usize, data: &mut [u8]) -> Result<(), String> {
            data.copy_from_slice(&self.data[at * BLOCK..at * BLOCK + data.len()]);
            Ok(())
        }
        fn write(&mut self, at: usize, data: &[u8]) -> Result<(), String> {
            assert!(data.len() % BLOCK == 0);
            for (i, b) in data.chunks(BLOCK).enumerate() {
                if self.left == 0 {
                    return Err(String::from("power"));
                }
                self.left -= 1;
                self.data[(at + i) * BLOCK..(at + i + 1) * BLOCK].copy_from_slice(b);
            }
            Ok(())
        }
        fn flush(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    fn some(n: u8) -> Vec<Record> {
        vec![(b'F', b"apps/a.lua".to_vec(), vec![n; 9000 + n as usize]), (b'S', b"llm".to_vec(), vec![n])]
    }

    #[test]
    fn check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn keeps() {
        let mut data = vec![0; 33 * BLOCK];
        let (mut a, r) = Area::open(Fake { data: &mut data, left: 999 }).unwrap();
        assert!(r.is_empty());
        a.save(&encode(&some(1))).unwrap();
        a.save(&encode(&some(2))).unwrap();
        assert!(a.save(&vec![0; a.capacity() + 1]).is_err());
        let (_, r) = Area::open(Fake { data: &mut data, left: 0 }).unwrap();
        assert_eq!(r, some(2));
        // all of it removed
        let (mut a, _) = Area::open(Fake { data: &mut data, left: 999 }).unwrap();
        a.save(&[]).unwrap();
        assert!(Area::open(Fake { data: &mut data, left: 0 }).unwrap().1.is_empty());
    }

    #[test]
    fn power_goes() {
        for left in 0..4 {
            let mut data = vec![0; 33 * BLOCK];
            let (mut a, _) = Area::open(Fake { data: &mut data, left: 999 }).unwrap();
            a.save(&encode(&some(1))).unwrap();
            let (mut a, _) = Area::open(Fake { data: &mut data, left }).unwrap();
            let saved = a.save(&encode(&some(2))).is_ok();
            assert!(!saved); // three blocks of contents and one for the head
            assert_eq!(Area::open(Fake { data: &mut data, left: 0 }).unwrap().1, some(1));
            // and it can be written again
            let (mut a, _) = Area::open(Fake { data: &mut data, left: 999 }).unwrap();
            a.save(&encode(&some(3))).unwrap();
            assert_eq!(Area::open(Fake { data: &mut data, left: 0 }).unwrap().1, some(3));
        }
    }

    #[test]
    fn scrubs() {
        let secret = b"a secret that must go".to_vec();
        let with = |n: usize| vec![(b'F', b"f".to_vec(), vec![7; n]), (b'S', b"wifi".to_vec(), secret.clone())];
        let there = |d: &[u8]| d.windows(secret.len()).any(|w| w == secret);
        let last = vec![(b'F', b"f".to_vec(), vec![7; 10])];
        // (in both slots, and further in than the last copy reaches)
        let mut full = vec![0; 33 * BLOCK];
        let (mut a, _) = Area::open(Fake { data: &mut full, left: 999 }).unwrap();
        for n in [20_000, 20_000] {
            a.save(&encode(&with(n))).unwrap();
        }
        a.save(&encode(&last)).unwrap();
        assert!(there(&full));
        for left in 0..40 {
            // the power may go at any time
            let mut data = full.clone();
            let (mut a, _) = Area::open(Fake { data: &mut data, left }).unwrap();
            let done = a.scrub().is_ok();
            assert_eq!(Area::open(Fake { data: &mut data, left: 0 }).unwrap().1, last);
            assert!(!done || !there(&data));
            assert!(done || left < 30);
        }
    }

    #[test]
    fn not_ours() {
        let mut data = vec![0; 33 * BLOCK];
        data[20 * BLOCK + 5] = 1;
        let before = data.clone();
        assert!(Area::open(Fake { data: &mut data, left: 999 }).is_err());
        assert!(data == before);
    }

    #[test]
    fn damaged() {
        let mut data = vec![0; 33 * BLOCK];
        let (mut a, _) = Area::open(Fake { data: &mut data, left: 999 }).unwrap();
        a.save(&encode(&some(1))).unwrap();
        a.save(&encode(&some(2))).unwrap();
        let newest = data.windows(16).rposition(|w| w[..8] == *b"TOMCOPY1" && w[8] == 2).unwrap();
        data[newest + BLOCK + 100] ^= 1; // the newest copy's contents
        assert_eq!(Area::open(Fake { data: &mut data, left: 0 }).unwrap().1, some(1));
        let other = data.windows(16).rposition(|w| w[..8] == *b"TOMCOPY1" && w[8] == 1).unwrap();
        data[other + 9] ^= 1; // and the other one's head
        assert!(Area::open(Fake { data: &mut data, left: 999 }).is_err());
    }
}

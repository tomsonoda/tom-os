// SPDX-License-Identifier: GPL-2.0-only
//! Passing an app to somebody on the same network: the messages. No access
//! to hardware (see share.rs for what is done with them).
//!
//! The one who gives it only answers, and the one who wants it asks; so
//! nothing can be pushed onto anybody. All are UDP datagrams to or from
//! PORT, in the clear: whoever is on the network can read what is passed
//! on. What protects from getting something else than was meant is that the
//! two people compare the `code`, which follows from the contents.

use alloc::string::String;
use alloc::vec::Vec;

use crate::package;

pub const PORT: u16 = 7843;
/// How much of the file one answer carries.
pub const PIECE: usize = 1024;
const MAGIC: &[u8; 8] = b"TOMPASS1";
/// The first question is at least as long as its answer, so that nothing
/// is gained by asking from a false address. (Pieces are longer than what
/// asks for them, but that takes the number in an offer.)
const ASK_LEN: usize = 320;
const TEXT: usize = 100;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Offer {
    /// tells one offer from another, also of the same sender
    pub session: u64,
    pub size: usize,
    /// the SHA-256 of the file
    pub digest: [u8; 32],
    /// as the sender says
    pub name: Vec<u8>,
    pub author: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    /// Who offers something? The number comes back in the answers.
    Ask(u64),
    Offer(u64, Offer),
    /// The piece at this place, please.
    Get(u64, usize),
    Piece(u64, usize, Vec<u8>),
}

fn put_text(out: &mut Vec<u8>, text: &[u8]) {
    let text = &text[..text.len().min(TEXT)];
    out.push(text.len() as u8);
    out.extend_from_slice(text);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn long(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn number(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?) as usize)
    }
    fn text(&mut self) -> Option<Vec<u8>> {
        let n = self.take(1)?[0] as usize;
        (n <= TEXT).then(|| self.take(n).map(<[u8]>::to_vec))?
    }
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        match self {
            Message::Ask(n) => {
                out.push(b'A');
                out.extend_from_slice(&n.to_le_bytes());
                out.resize(ASK_LEN, 0);
            }
            Message::Offer(n, o) => {
                out.push(b'O');
                out.extend_from_slice(&n.to_le_bytes());
                out.extend_from_slice(&o.session.to_le_bytes());
                out.extend_from_slice(&(o.size as u32).to_le_bytes());
                out.extend_from_slice(&o.digest);
                put_text(&mut out, &o.name);
                put_text(&mut out, &o.author);
            }
            Message::Get(session, at) => {
                out.push(b'G');
                out.extend_from_slice(&session.to_le_bytes());
                out.extend_from_slice(&(*at as u32).to_le_bytes());
            }
            Message::Piece(session, at, data) => {
                out.push(b'P');
                out.extend_from_slice(&session.to_le_bytes());
                out.extend_from_slice(&(*at as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
        }
        out
    }

    /// None for anything that is not exactly one of the messages.
    pub fn decode(data: &[u8]) -> Option<Message> {
        let mut r = Reader(data);
        if r.take(8)? != MAGIC {
            return None;
        }
        let kind = r.take(1)?[0];
        let n = r.long()?;
        let message = match kind {
            b'A' if data.len() == ASK_LEN => return Some(Message::Ask(n)),
            b'O' => {
                let (session, size) = (r.long()?, r.number()?);
                let digest = r.take(32)?.try_into().ok()?;
                let (name, author) = (r.text()?, r.text()?);
                if size == 0 || size > package::MAX {
                    return None;
                }
                Message::Offer(n, Offer { session, size, digest, name, author })
            }
            b'G' => Message::Get(n, r.number().filter(|at| at % PIECE == 0 && *at < package::MAX)?),
            b'P' => {
                let at = r.number().filter(|at| at % PIECE == 0 && *at < package::MAX)?;
                let data = r.take(r.0.len()).filter(|d| (1..=PIECE).contains(&d.len()))?;
                Message::Piece(n, at, data.to_vec())
            }
            _ => return None,
        };
        r.0.is_empty().then_some(message)
    }
}

/// What both people see and compare: 60 bits of the digest. Finding other
/// contents with the same code takes about 2^60 attempts.
pub fn code(digest: &[u8; 32]) -> String {
    const LETTERS: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz023456789";
    let bits = u64::from_be_bytes([digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7]]);
    let mut out = String::new();
    for i in 0..12 {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        out.push(LETTERS[(bits >> (59 - 5 * i)) as usize & 31] as char);
    }
    out
}

/// A file that arrives in pieces, in any order and possibly more than once.
pub struct Incoming {
    data: Vec<u8>,
    have: Vec<bool>,
}

impl Incoming {
    /// None if there is too little memory.
    pub fn new(size: usize) -> Option<Incoming> {
        let (mut data, mut have) = (Vec::new(), Vec::new());
        if size > package::MAX || data.try_reserve_exact(size).is_err() || have.try_reserve_exact(size.div_ceil(PIECE)).is_err() {
            return None;
        }
        data.resize(size, 0);
        have.resize(size.div_ceil(PIECE), false);
        Some(Incoming { data, have })
    }

    /// Puts a piece in its place; false if it does not belong there.
    pub fn add(&mut self, at: usize, piece: &[u8]) -> bool {
        let Some(slot) = self.have.get_mut(at / PIECE).filter(|_| at % PIECE == 0) else { return false };
        let end = (at + PIECE).min(self.data.len());
        if piece.len() != end - at {
            return false;
        }
        if !core::mem::replace(slot, true) {
            self.data[at..end].copy_from_slice(piece);
        }
        true
    }

    /// The places of the first few pieces that are missing.
    pub fn missing(&self, most: usize) -> Vec<usize> {
        self.have.iter().enumerate().filter(|(_, have)| !**have).take(most).map(|(i, _)| i * PIECE).collect()
    }

    pub fn done(self) -> Option<Vec<u8>> {
        self.have.iter().all(|&h| h).then_some(self.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Message> {
        let offer = Offer { session: 7, size: 5000, digest: [9; 32], name: b"gift".to_vec(), author: b"Ada".to_vec() };
        [Message::Ask(1 << 60), Message::Offer(3, offer), Message::Get(7, 2048), Message::Piece(7, 1024, vec![5; 1000])].into()
    }

    #[test]
    fn messages_come_back() {
        for m in all() {
            assert_eq!(Message::decode(&m.encode()), Some(m));
        }
    }

    #[test]
    fn an_answer_to_an_unknown_address_is_not_longer_than_the_question() {
        let offer = Offer { session: 1, size: 1, digest: [0; 32], name: vec![b'n'; 300], author: vec![b'a'; 300] };
        assert!(Message::Offer(0, offer).encode().len() <= Message::Ask(0).encode().len());
    }

    #[test]
    fn nothing_else_is_taken_for_a_message() {
        let mut seed = 1u32;
        for m in all() {
            let whole = m.encode();
            for n in 0..whole.len() {
                // (a shorter piece is a piece, that does not fit in its place)
                assert!(Message::decode(&whole[..n]).is_none() || matches!(m, Message::Piece(..)) && n > 21);
            }
            if !matches!(m, Message::Piece(..)) {
                assert_eq!(Message::decode(&[&whole[..], b"x"].concat()), None);
            }
            for _ in 0..20_000 {
                let mut bad = whole.clone();
                for _ in 0..3 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let at = (seed >> 8) as usize % bad.len();
                    bad[at] = seed as u8;
                }
                match Message::decode(&bad) {
                    Some(Message::Offer(_, o)) => assert!((1..=package::MAX).contains(&o.size) && o.name.len() <= TEXT),
                    Some(Message::Get(_, at)) => assert!(at < package::MAX && at % PIECE == 0),
                    Some(Message::Piece(_, at, d)) => assert!(at < package::MAX && d.len() <= PIECE),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn pieces_make_the_file_in_any_order() {
        let file: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut f = Incoming::new(file.len()).unwrap();
        assert!(!f.add(1, &[0; PIECE]) && !f.add(0, &[0; 5]) && !f.add(4096, &[0; PIECE]) && !f.add(5120, &[0; 1]));
        assert!(!f.add(usize::MAX / PIECE * PIECE, &[0; PIECE]));
        for at in [4096, 0, 2048, 0, 3072] {
            assert!(f.add(at, &file[at..(at + PIECE).min(file.len())]));
        }
        assert!(f.add(0, &[1; PIECE])); // again, with something else: the first stays
        assert_eq!(f.missing(9), [1024]);
        assert!(f.add(1024, &file[1024..2048]));
        assert_eq!(f.done(), Some(file));
        assert!(Incoming::new(package::MAX + 1).is_none());
        assert_eq!(Incoming::new(10).unwrap().done(), None);
    }

    #[test]
    fn codes() {
        assert_eq!(code(&[0; 32]), "aaaa-aaaa-aaaa");
        let mut d = [0; 32];
        d[7] = 0x10;
        assert_eq!(code(&d), "aaaa-aaaa-aaab");
        d[7] = 0x1F; // the last four bits are not in it
        assert_eq!(code(&d), "aaaa-aaaa-aaab");
        d[0] = 0x80; // the first five bits are the first letter
        assert_eq!(code(&d), "taaa-aaaa-aaab");
    }
}

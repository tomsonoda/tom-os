// SPDX-License-Identifier: GPL-2.0-only
//! Passing an app to somebody on the same network: the messages. No access
//! to hardware (see share.rs for what is done with them).
//!
//! The one who gives it only answers, and the one who wants it asks; so
//! nothing can be pushed onto anybody. All are UDP datagrams to or from
//! PORT.
//!
//! Each question carries a new X25519 public key, and each answer to it
//! another; from the two, both sides make the same keys, with which the
//! offer (name, author, size, SHA-256) and every piece are encrypted and
//! checked. Somebody who only listens learns that something was passed on,
//! between which devices, and about how big it was.
//!
//! Somebody in between could make keys with each side. What shows that is
//! the `code` that both screens show: it follows from the contents and from
//! both public keys, so with somebody in between the two codes differ. (To
//! make them agree, that one would have to try about 2^60 keys while the
//! receiver waits.)

use alloc::string::String;
use alloc::vec::Vec;

use crate::cipher::{Keys, TAG};
use crate::package;
use crate::sha256::sha256;

pub const PORT: u16 = 7843;
/// How much of the file one answer carries.
pub const PIECE: usize = 1024;
const MAGIC: &[u8; 8] = b"TOMPASS2";
/// The first question is at least as long as its answer, so that nothing
/// is gained by asking from a false address. (Pieces are longer than what
/// asks for them, but that takes the session number in an offer.)
const ASK_LEN: usize = 320;
const TEXT: usize = 100;

/// What an offer says, encrypted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Offer {
    pub size: usize,
    /// the SHA-256 of the file
    pub digest: [u8; 32],
    /// as the sender says
    pub name: Vec<u8>,
    pub author: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    /// Who offers something? The number comes back in the answers; the key
    /// is the asker's public key for this question.
    Ask(u64, [u8; 32]),
    /// An answer: the number asked with, a session number, the sender's
    /// public key, and the encrypted offer.
    Offer(u64, u64, [u8; 32], Vec<u8>),
    /// The piece at this place, please.
    Get(u64, usize),
    /// The piece at this place, encrypted.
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
    fn key(&mut self) -> Option<[u8; 32]> {
        self.take(32)?.try_into().ok()
    }
    fn text(&mut self) -> Option<Vec<u8>> {
        let n = self.take(1)?[0] as usize;
        (n <= TEXT).then(|| self.take(n).map(<[u8]>::to_vec))?
    }
}

const OFFER_MOST: usize = 4 + 32 + 2 + 2 * TEXT + TAG;

impl Offer {
    fn encode(&self) -> Vec<u8> {
        let mut out = (self.size as u32).to_le_bytes().to_vec();
        out.extend_from_slice(&self.digest);
        put_text(&mut out, &self.name);
        put_text(&mut out, &self.author);
        out
    }

    fn decode(data: &[u8]) -> Option<Offer> {
        let mut r = Reader(data);
        let size = r.number().filter(|&s| (1..=package::MAX).contains(&s))?;
        let digest = r.take(32)?.try_into().ok()?;
        let (name, author) = (r.text()?, r.text()?);
        r.0.is_empty().then_some(Offer { size, digest, name, author })
    }
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        match self {
            Message::Ask(n, key) => {
                out.push(b'A');
                out.extend_from_slice(&n.to_le_bytes());
                out.extend_from_slice(key);
                out.resize(ASK_LEN, 0);
            }
            Message::Offer(n, session, key, sealed) => {
                out.push(b'O');
                out.extend_from_slice(&n.to_le_bytes());
                out.extend_from_slice(&session.to_le_bytes());
                out.extend_from_slice(key);
                out.extend_from_slice(sealed);
            }
            Message::Get(session, at) => {
                out.push(b'G');
                out.extend_from_slice(&session.to_le_bytes());
                out.extend_from_slice(&(*at as u32).to_le_bytes());
            }
            Message::Piece(session, at, sealed) => {
                out.push(b'P');
                out.extend_from_slice(&session.to_le_bytes());
                out.extend_from_slice(&(*at as u32).to_le_bytes());
                out.extend_from_slice(sealed);
            }
        }
        out
    }

    /// None for anything that is not exactly one of the messages. (Whether
    /// what is encrypted in it is right is found when it is opened.)
    pub fn decode(data: &[u8]) -> Option<Message> {
        let mut r = Reader(data);
        if r.take(8)? != MAGIC {
            return None;
        }
        let kind = r.take(1)?[0];
        let n = r.long()?;
        let message = match kind {
            b'A' if data.len() == ASK_LEN => return Some(Message::Ask(n, r.key()?)),
            b'O' => {
                let (session, key) = (r.long()?, r.key()?);
                let sealed = r.take(r.0.len()).filter(|s| (TAG..=OFFER_MOST).contains(&s.len()))?;
                Message::Offer(n, session, key, sealed.to_vec())
            }
            b'G' => Message::Get(n, r.number().filter(|at| at % PIECE == 0 && *at < package::MAX)?),
            b'P' => {
                let at = r.number().filter(|at| at % PIECE == 0 && *at < package::MAX)?;
                let sealed = r.take(r.0.len()).filter(|d| (1 + TAG..=PIECE + TAG).contains(&d.len()))?;
                Message::Piece(n, at, sealed.to_vec())
            }
            _ => return None,
        };
        r.0.is_empty().then_some(message)
    }
}

/// What the two sides share once they have each other's public keys.
pub struct Agreed {
    offer: Keys,
    pieces: Keys,
    /// what both public keys and numbers are, for the code
    transcript: [u8; 32],
}

impl Agreed {
    /// `shared`: X25519 of one's own secret and the other's public key.
    pub fn new(shared: &[u8; 32], n: u64, ask_key: &[u8; 32], session: u64, offer_key: &[u8; 32]) -> Agreed {
        let transcript = sha256(&[&b"tom-os pass\0"[..], &n.to_le_bytes(), ask_key, &session.to_le_bytes(), offer_key].concat());
        Agreed { offer: Keys::new(shared, &transcript, b"offer"), pieces: Keys::new(shared, &transcript, b"pieces"), transcript }
    }

    pub fn seal_offer(&self, o: &Offer) -> Vec<u8> {
        self.offer.seal(&[0; 12], b"", &o.encode())
    }

    pub fn open_offer(&self, sealed: &[u8]) -> Option<Offer> {
        Offer::decode(&self.offer.open(&[0; 12], b"", sealed)?)
    }

    fn nonce(at: usize) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[..4].copy_from_slice(&(at as u32).to_le_bytes());
        n[11] = b'P';
        n
    }

    pub fn seal_piece(&self, at: usize, piece: &[u8]) -> Vec<u8> {
        self.pieces.seal(&Agreed::nonce(at), b"", piece)
    }

    pub fn open_piece(&self, at: usize, sealed: &[u8]) -> Option<Vec<u8>> {
        self.pieces.open(&Agreed::nonce(at), b"", sealed)
    }

    /// What both people see and compare: 60 bits of a hash of the
    /// contents' SHA-256 and of the keys of both sides.
    pub fn code(&self, digest: &[u8; 32]) -> String {
        code(&sha256(&[&b"tom-os code\0"[..], digest, &self.transcript].concat()))
    }
}

/// 60 bits as 12 letters, in threes of four.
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
    use crate::curve25519::{x25519, x25519_public};

    fn offer() -> Offer {
        Offer { size: 5000, digest: [9; 32], name: b"gift".to_vec(), author: b"Ada".to_vec() }
    }

    fn all() -> Vec<Message> {
        [
            Message::Ask(1 << 60, [4; 32]),
            Message::Offer(3, 7, [5; 32], vec![6; 70]),
            Message::Get(7, 2048),
            Message::Piece(7, 1024, vec![5; 1000 + TAG]),
        ]
        .into()
    }

    #[test]
    fn messages_come_back() {
        for m in all() {
            assert_eq!(Message::decode(&m.encode()), Some(m));
        }
    }

    #[test]
    fn an_answer_to_an_unknown_address_is_not_longer_than_the_question() {
        let o = Offer { size: 1, digest: [0; 32], name: vec![b'n'; 300], author: vec![b'a'; 300] };
        let sealed = Agreed::new(&[1; 32], 0, &[2; 32], 0, &[3; 32]).seal_offer(&o);
        let answer = Message::Offer(0, 0, [0; 32], sealed).encode();
        assert!(Message::decode(&answer).is_some());
        assert!(answer.len() <= Message::Ask(0, [0; 32]).encode().len());
    }

    #[test]
    fn nothing_else_is_taken_for_a_message() {
        let mut seed = 1u32;
        for m in all() {
            let whole = m.encode();
            for n in 0..whole.len() {
                // (a shorter piece or offer is one, that does not open)
                assert!(Message::decode(&whole[..n]).is_none() || matches!(m, Message::Piece(..) | Message::Offer(..)));
            }
            if matches!(m, Message::Ask(..) | Message::Get(..)) {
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
                    Some(Message::Offer(_, _, _, s)) => assert!(s.len() <= OFFER_MOST),
                    Some(Message::Get(_, at)) => assert!(at < package::MAX && at % PIECE == 0),
                    Some(Message::Piece(_, at, d)) => assert!(at < package::MAX && d.len() <= PIECE + TAG),
                    _ => {}
                }
            }
        }
    }

    /// Both sides, with their own secrets, agree; somebody in between does
    /// not get the same code; nothing changed opens.
    #[test]
    fn agreeing() {
        let (asker, giver, other) = ([11u8; 32], [22u8; 32], [33u8; 32]);
        let (ask_key, offer_key, other_key) = (x25519_public(&asker), x25519_public(&giver), x25519_public(&other));
        let a = Agreed::new(&x25519(&asker, &offer_key), 5, &ask_key, 9, &offer_key);
        let g = Agreed::new(&x25519(&giver, &ask_key), 5, &ask_key, 9, &offer_key);
        let sealed = g.seal_offer(&offer());
        assert_eq!(a.open_offer(&sealed), Some(offer()));
        assert_eq!(a.code(&[9; 32]), g.code(&[9; 32]));
        assert_ne!(a.code(&[9; 32]), a.code(&[8; 32]));
        let piece = g.seal_piece(2048, b"part of an app");
        assert_eq!(a.open_piece(2048, &piece).unwrap(), b"part of an app");
        assert!(a.open_piece(1024, &piece).is_none(), "a piece in another place");
        assert!(a.open_offer(&piece).is_none(), "a piece for an offer");
        // somebody in between, with a key of its own towards the asker
        let m = Agreed::new(&x25519(&other, &ask_key), 5, &ask_key, 9, &other_key);
        let a2 = Agreed::new(&x25519(&asker, &other_key), 5, &ask_key, 9, &other_key);
        assert_eq!(a2.code(&[9; 32]), m.code(&[9; 32]));
        assert_ne!(a2.code(&[9; 32]), g.code(&[9; 32]));
        // or one that only listens
        assert!(Agreed::new(&x25519(&other, &offer_key), 5, &ask_key, 9, &offer_key).open_offer(&sealed).is_none());
        // the numbers are part of it
        assert_ne!(Agreed::new(&x25519(&asker, &offer_key), 6, &ask_key, 9, &offer_key).code(&[9; 32]), g.code(&[9; 32]));
        assert_ne!(Agreed::new(&x25519(&asker, &offer_key), 5, &ask_key, 10, &offer_key).code(&[9; 32]), g.code(&[9; 32]));
        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert!(a.open_offer(&bad).is_none());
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

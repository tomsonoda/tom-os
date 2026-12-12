// SPDX-License-Identifier: GPL-2.0-only
//! Certificates (X.509, RFC 5280), as far as TLS needs them: is this the
//! server we asked for, and does a root we trust vouch for it?
//!
//! Only RSA keys and SHA-256 RSA signatures are accepted. Elliptic curves
//! of 256 bits (P-256, and so ECDSA certificates) are left out on purpose:
//! in December 2026 the NSA, CISA and the ONCD advised moving off curves
//! other than P-384 and P-521, after AI labs reported new results; RSA was
//! not named. A server that offers only such certificates is refused.

use alloc::vec::Vec;

use crate::rsa::{self, Public};
use crate::sha256::sha256;

// ------------------------------------------------------------------- DER

/// One element: its tag, its contents, and the whole of it.
struct Der<'a> {
    tag: u8,
    body: &'a [u8],
    whole: &'a [u8],
}

/// Reads the element at the start of `p`; gives it and what follows.
fn read(p: &[u8]) -> Option<(Der<'_>, &[u8])> {
    let tag = *p.first()?;
    if tag & 0x1F == 0x1F {
        return None; // (long tags do not occur in certificates)
    }
    let first = *p.get(1)? as usize;
    let (len, head) = if first < 0x80 {
        (first, 2)
    } else {
        let count = first & 0x7F;
        if count == 0 || count > 3 {
            return None;
        }
        let mut len = 0usize;
        for &b in p.get(2..2 + count)? {
            len = len << 8 | b as usize;
        }
        if len < 0x80 || (count > 1 && len >> (8 * (count - 1)) == 0) {
            return None; // not the shortest form, so not DER
        }
        (len, 2 + count)
    };
    let end = head.checked_add(len)?;
    let whole = p.get(..end)?;
    Some((Der { tag, body: &whole[head..], whole }, &p[end..]))
}

/// The element at the start of `p`, which must have tag `tag`.
fn expect(p: &[u8], tag: u8) -> Option<(Der<'_>, &[u8])> {
    read(p).filter(|(d, _)| d.tag == tag)
}

/// All the elements in `p`.
fn elements(mut p: &[u8]) -> Option<Vec<Der<'_>>> {
    let mut out = Vec::new();
    while !p.is_empty() {
        let (d, rest) = read(p)?;
        out.push(d);
        p = rest;
    }
    Some(out)
}

const SEQUENCE: u8 = 0x30;
const OID: u8 = 0x06;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const BOOLEAN: u8 = 0x01;

// 1.2.840.113549.1.1.1 and .11
const RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const SHA256_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
// 2.5.29.x
const KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const CERTIFICATE_POLICIES: &[u8] = &[0x55, 0x1d, 0x20];
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];

/// Seconds since 1970 of a UTCTime (YYMMDDHHMMSSZ) or GeneralizedTime
/// (YYYYMMDDHHMMSSZ).
fn time(d: &Der) -> Option<i64> {
    let s = d.body;
    let digits = |p: &[u8]| -> Option<i64> {
        p.iter().try_fold(0i64, |v, &c| c.is_ascii_digit().then(|| v * 10 + (c - b'0') as i64))
    };
    let (year, rest) = match (d.tag, s.len()) {
        (0x17, 13) => {
            let y = digits(&s[..2])?;
            (if y < 50 { 2000 + y } else { 1900 + y }, &s[2..])
        }
        (0x18, 15) => (digits(&s[..4])?, &s[4..]),
        _ => return None,
    };
    if rest[10] != b'Z' {
        return None;
    }
    let (month, day) = (digits(&rest[..2])?, digits(&rest[2..4])?);
    let (h, m, sec) = (digits(&rest[4..6])?, digits(&rest[6..8])?, digits(&rest[8..10])?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || sec > 60 {
        return None;
    }
    // days from 1970-01-01 (the civil-from-days algorithm turned around)
    let (y, mo) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * mo + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + m * 60 + sec)
}

// ----------------------------------------------------------- certificates

pub struct Certificate<'a> {
    /// what is signed
    tbs: &'a [u8],
    signature: &'a [u8],
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    not_before: i64,
    not_after: i64,
    pub key: Public,
    /// may sign other certificates
    ca: bool,
    names: Vec<&'a [u8]>,
}

/// Reads a certificate. Anything this module does not accept (another
/// kind of key or signature, an extension it does not know marked as
/// critical) makes it unreadable.
pub fn parse(der: &[u8]) -> Option<Certificate<'_>> {
    let (cert, rest) = expect(der, SEQUENCE)?;
    if !rest.is_empty() {
        return None;
    }
    let (tbs, p) = expect(cert.body, SEQUENCE)?;
    let (alg, p) = expect(p, SEQUENCE)?;
    let (sig, p) = expect(p, BIT_STRING)?;
    if !p.is_empty() || expect(alg.body, OID)?.0.body != SHA256_WITH_RSA || sig.body.first() != Some(&0) {
        return None;
    }

    let mut p = tbs.body;
    if p.first() == Some(&0xA0) {
        let (version, rest) = read(p)?;
        if version.body != [INTEGER, 1, 2] {
            return None; // only version 3
        }
        p = rest;
    }
    let (_serial, p) = expect(p, INTEGER)?;
    let (inner_alg, p) = expect(p, SEQUENCE)?;
    let (issuer, p) = expect(p, SEQUENCE)?;
    let (validity, p) = expect(p, SEQUENCE)?;
    let (subject, p) = expect(p, SEQUENCE)?;
    let (spki, mut p) = expect(p, SEQUENCE)?;
    if inner_alg.whole != alg.whole {
        return None;
    }
    let times = elements(validity.body)?;
    let [not_before, not_after] = &times[..] else { return None };

    // the key: rsaEncryption, then RSAPublicKey in a bit string
    let (key_alg, rest) = expect(spki.body, SEQUENCE)?;
    let (bits, _) = expect(rest, BIT_STRING)?;
    if expect(key_alg.body, OID)?.0.body != RSA_ENCRYPTION || bits.body.first() != Some(&0) {
        return None;
    }
    let (rsa_key, _) = expect(&bits.body[1..], SEQUENCE)?;
    let (n, rest) = expect(rsa_key.body, INTEGER)?;
    let (e, _) = expect(rest, INTEGER)?;
    let n = n.body.strip_prefix(&[0]).unwrap_or(n.body).to_vec();
    if e.body.is_empty() || e.body.len() > 4 {
        return None;
    }
    let e = e.body.iter().fold(0u32, |v, &b| v << 8 | b as u32);

    let mut ca = false;
    let mut names = Vec::new();
    while let Some((d, rest)) = read(p) {
        p = rest;
        if d.tag != 0xA3 {
            continue; // issuer and subject unique IDs
        }
        let (list, _) = expect(d.body, SEQUENCE)?;
        for ext in elements(list.body)? {
            let mut parts = elements(ext.body)?.into_iter();
            let id = parts.next().filter(|d| d.tag == OID)?;
            let mut value = parts.next()?;
            let mut critical = false;
            if value.tag == BOOLEAN {
                critical = value.body == [0xFF];
                value = parts.next()?;
            }
            if value.tag != OCTET_STRING {
                return None;
            }
            match id.body {
                BASIC_CONSTRAINTS => {
                    let (seq, _) = expect(value.body, SEQUENCE)?;
                    ca = expect(seq.body, BOOLEAN).is_some_and(|(b, _)| b.body == [0xFF]);
                }
                SUBJECT_ALT_NAME => {
                    let (seq, _) = expect(value.body, SEQUENCE)?;
                    names.extend(elements(seq.body)?.into_iter().filter(|n| n.tag == 0x82).map(|n| n.body));
                }
                KEY_USAGE | CERTIFICATE_POLICIES | EXTENDED_KEY_USAGE => {}
                _ if critical => return None,
                _ => {}
            }
        }
    }
    Some(Certificate {
        tbs: tbs.whole,
        signature: &sig.body[1..],
        issuer: issuer.whole,
        subject: subject.whole,
        not_before: time(not_before)?,
        not_after: time(not_after)?,
        key: Public { n, e },
        ca,
        names,
    })
}

impl Certificate<'_> {
    /// Was this signed with `key`?
    fn signed_by(&self, key: &Public) -> bool {
        rsa::verify_pkcs1_sha256(key, &sha256(self.tbs), self.signature)
    }

    fn names_host(&self, host: &str) -> bool {
        let host = host.as_bytes();
        self.names.iter().any(|name| {
            if name.eq_ignore_ascii_case(host) {
                return true;
            }
            // "*.example.com" stands for one label
            let Some(rest) = name.strip_prefix(b"*.") else { return false };
            let Some(dot) = host.iter().position(|&c| c == b'.') else { return false };
            dot > 0 && host[dot + 1..].eq_ignore_ascii_case(rest)
        })
    }
}

/// A root certificate we trust: its name and its key.
pub struct Anchor {
    pub subject: &'static [u8],
    pub n: &'static [u8],
    pub e: u32,
}

/// The time to check certificates against: seconds since 1970, and whether
/// the clock is known (a phone may have none: then only expiry is checked,
/// against when this kernel was built).
#[derive(Clone, Copy)]
pub struct Now {
    pub seconds: i64,
    pub known: bool,
}

/// Checks the certificates a server sent (its own first) for `host`, and
/// gives the server's key.
pub fn verify(chain: &[&[u8]], host: &str, now: Now, anchors: &[Anchor]) -> Result<Public, &'static str> {
    let certs: Vec<Certificate> =
        chain.iter().take(5).map(|c| parse(c)).collect::<Option<_>>().ok_or("a certificate that is not RSA with SHA-256, or not readable")?;
    let leaf = certs.first().ok_or("no certificate")?;
    if !leaf.names_host(host) {
        return Err("the certificate is for another name");
    }
    for (i, c) in certs.iter().enumerate() {
        if now.seconds > c.not_after {
            return Err("a certificate has expired");
        }
        if now.known && now.seconds < c.not_before {
            return Err("a certificate is not valid yet (is the clock right?)");
        }
        if i > 0 && !c.ca {
            return Err("a certificate in the chain may not sign others");
        }
        if let Some(a) = anchors.iter().find(|a| a.subject == c.issuer) {
            let key = Public { n: a.n.to_vec(), e: a.e };
            return if c.signed_by(&key) { Ok(leaf.key.clone()) } else { Err("a signature does not match") };
        }
        let next = certs.get(i + 1).ok_or("no root we trust signed the certificates")?;
        if next.subject != c.issuer || !c.signed_by(&next.key) {
            return Err("a signature does not match");
        }
    }
    Err("no root we trust signed the certificates")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    const CHAIN: &str = include_str!("../../tests/host/api_chain.txt");

    fn chain() -> (Vec<Vec<u8>>, i64) {
        let mut when = 0;
        let mut certs = Vec::new();
        for line in CHAIN.lines() {
            if let Some(t) = line.strip_prefix("# at ") {
                when = t.trim().parse().unwrap();
            } else if !line.starts_with('#') && !line.is_empty() {
                certs.push(unhex(line.trim()));
            }
        }
        (certs, when)
    }

    #[test]
    fn times() {
        let t = |tag, s: &str| time(&Der { tag, body: s.as_bytes(), whole: &[] });
        assert_eq!(t(0x17, "700101000000Z"), Some(0));
        assert_eq!(t(0x17, "491231235959Z"), Some(2524607999));
        assert_eq!(t(0x18, "20360622000000Z"), Some(2097705600));
        assert_eq!(t(0x18, "20240229120000Z"), Some(1709208000));
        assert_eq!(t(0x18, "20240229120000+"), None);
        assert_eq!(t(0x17, "701301000000Z"), None);
    }

    /// What api.anthropic.com sent when asked for RSA (see the file).
    #[test]
    fn api_anthropic_com() {
        let (certs, when) = chain();
        let refs: Vec<&[u8]> = certs.iter().map(|c| &c[..]).collect();
        let now = Now { seconds: when, known: true };
        let key = verify(&refs, "api.anthropic.com", now, crate::roots::ANCHORS).unwrap();
        assert_eq!(key, parse(&certs[0]).unwrap().key);
        // without the cross-signed root at the end
        assert!(verify(&refs[..2], "api.anthropic.com", now, crate::roots::ANCHORS).is_ok());
        assert!(verify(&refs, "api.anthropic.co", now, crate::roots::ANCHORS).is_err());
        assert!(verify(&refs, "x.api.anthropic.com", now, crate::roots::ANCHORS).is_err());
        assert!(verify(&refs[..1], "api.anthropic.com", now, crate::roots::ANCHORS).is_err());
        assert!(verify(&refs, "api.anthropic.com", now, &[]).is_err());
        let later = Now { seconds: when + 400 * 86400, known: true };
        assert_eq!(verify(&refs, "api.anthropic.com", later, crate::roots::ANCHORS), Err("a certificate has expired"));
        let unknown = Now { seconds: 1_700_000_000, known: false };
        assert!(verify(&refs, "api.anthropic.com", unknown, crate::roots::ANCHORS).is_ok());
        let early = Now { seconds: 1_700_000_000, known: true };
        assert!(verify(&refs, "api.anthropic.com", early, crate::roots::ANCHORS).is_err());
        // a changed byte anywhere in what is signed
        for (i, at) in [(0, 200), (1, 300)] {
            let mut bad = certs.clone();
            bad[i][at] ^= 1;
            let refs: Vec<&[u8]> = bad.iter().map(|c| &c[..]).collect();
            assert!(verify(&refs, "api.anthropic.com", now, crate::roots::ANCHORS).is_err());
        }
        // the leaf may not stand in for a CA
        let refs2: Vec<&[u8]> = vec![&certs[0], &certs[0], &certs[1]];
        assert!(verify(&refs2, "api.anthropic.com", now, crate::roots::ANCHORS).is_err());
    }

    #[test]
    fn wildcards() {
        let c = Certificate {
            tbs: &[],
            signature: &[],
            issuer: &[],
            subject: &[],
            not_before: 0,
            not_after: 0,
            key: Public { n: Vec::new(), e: 0 },
            ca: false,
            names: vec![b"*.example.com", b"Exact.org"],
        };
        assert!(c.names_host("a.example.com") && c.names_host("exact.ORG"));
        assert!(!c.names_host("example.com") && !c.names_host("a.b.example.com") && !c.names_host(".example.com"));
    }
}

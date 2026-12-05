// SPDX-License-Identifier: GPL-2.0-only
//! A TLS 1.3 client (RFC 8446) with one choice of each thing:
//!
//!   key exchange  X25519MLKEM768 (ML-KEM-768 together with X25519), so
//!                 what is recorded today cannot be read with a quantum
//!                 computer later, nor if one of the two is broken
//!   cipher        TLS_CHACHA20_POLY1305_SHA256
//!   server's key  RSA (rsa_pss_rsae_sha256), its certificates RSA with
//!                 SHA-256 up to a root in roots.rs; no elliptic curves of
//!                 256 bits (see x509.rs)
//!
//! A server that cannot do these is refused, not met halfway. There is no
//! resumption, no early data and no client certificate.
//!
//! The client does no input or output of its own: bytes that arrive are
//! given to `input`, and `output` gives what is to be sent.

use alloc::string::String;
use alloc::vec::Vec;

use crate::cipher::{aead_open, aead_seal, hmac, same};
use crate::curve25519::{x25519, x25519_public};
use crate::mlkem;
use crate::rsa::{self, Public};
use crate::sha256::sha256;
use crate::x509::{self, Anchor, Now};

const HANDSHAKE: u8 = 22;
const APPLICATION: u8 = 23;
const ALERT: u8 = 21;
const CHANGE_CIPHER_SPEC: u8 = 20;

const CLIENT_HELLO: u8 = 1;
const SERVER_HELLO: u8 = 2;
const NEW_SESSION_TICKET: u8 = 4;
const ENCRYPTED_EXTENSIONS: u8 = 8;
const CERTIFICATE: u8 = 11;
const CERTIFICATE_VERIFY: u8 = 15;
const FINISHED: u8 = 20;
const KEY_UPDATE: u8 = 24;

const CHACHA20_POLY1305_SHA256: u16 = 0x1303;
const X25519MLKEM768: u16 = 0x11EC;
const RSA_PSS_RSAE_SHA256: u16 = 0x0804;
const RSA_PKCS1_SHA256: u16 = 0x0401;

/// The random of a HelloRetryRequest (SHA-256 of "HelloRetryRequest").
const RETRY: [u8; 32] = [
    0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11, 0xBE, 0x1D, 0x8C, 0x02, 0x1E, 0x65, 0xB8, 0x91,
    0xC2, 0xA2, 0x11, 0x16, 0x7A, 0xBB, 0x8C, 0x5E, 0x07, 0x9E, 0x09, 0xE2, 0xC8, 0xA8, 0x33, 0x9C,
];

const MAX_RECORD: usize = 16384;

pub type Error = &'static str;

// ------------------------------------------------------------- key schedule

/// HKDF-Expand-Label (RFC 8446, 7.1) for up to 32 bytes.
fn expand_label(secret: &[u8; 32], label: &str, context: &[u8], len: usize) -> [u8; 32] {
    let full = [b"tls13 ", label.as_bytes()].concat();
    let info = [&(len as u16).to_be_bytes()[..], &[full.len() as u8], &full, &[context.len() as u8], context].concat();
    let mut out = hmac(secret, &[&info, &[1]]);
    out[len..].fill(0);
    out
}

fn extract(salt: &[u8; 32], secret: &[u8]) -> [u8; 32] {
    hmac(salt, &[secret])
}

fn derived(secret: &[u8; 32]) -> [u8; 32] {
    expand_label(secret, "derived", &sha256(&[]), 32)
}

/// The key, nonce base and sequence number of one direction.
struct Direction {
    key: [u8; 32],
    iv: [u8; 12],
    seq: u64,
    secret: [u8; 32],
}

impl Direction {
    fn new(secret: [u8; 32]) -> Direction {
        let iv = expand_label(&secret, "iv", &[], 12);
        Direction { key: expand_label(&secret, "key", &[], 32), iv: iv[..12].try_into().unwrap(), seq: 0, secret }
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut n = self.iv;
        for (a, b) in n[4..].iter_mut().zip(self.seq.to_be_bytes()) {
            *a ^= b;
        }
        self.seq += 1;
        n
    }

    fn next(&self) -> Direction {
        Direction::new(expand_label(&self.secret, "traffic upd", &[], 32))
    }
}

// ----------------------------------------------------------------- reading

/// Reads big-endian numbers and length-prefixed pieces.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (a, b) = self.0.split_at_checked(n).ok_or("a message from the server is cut short")?;
        self.0 = b;
        Ok(a)
    }
    fn number(&mut self, n: usize) -> Result<usize, Error> {
        Ok(self.bytes(n)?.iter().fold(0, |v, &b| v << 8 | b as usize))
    }
    /// A piece with an n-byte length in front.
    fn piece(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let len = self.number(n)?;
        self.bytes(len)
    }
}

fn with_length(n: usize, body: &[u8]) -> Vec<u8> {
    let mut out = (body.len() as u32).to_be_bytes()[4 - n..].to_vec();
    out.extend_from_slice(body);
    out
}

fn extension(kind: u16, body: &[u8]) -> Vec<u8> {
    [&kind.to_be_bytes()[..], &with_length(2, body)].concat()
}

// ----------------------------------------------------------------- client

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    ServerHello,
    EncryptedExtensions,
    Certificate,
    CertificateVerify,
    Finished,
    Connected,
    Closed,
}

pub struct Client {
    host: String,
    now: Now,
    anchors: &'static [Anchor],
    state: State,
    session: [u8; 32],
    x25519: [u8; 32],
    mlkem: Vec<u8>,
    /// the handshake messages so far
    transcript: Vec<u8>,
    handshake_secret: [u8; 32],
    client_hs: [u8; 32],
    server_hs: [u8; 32],
    server_key: Option<Public>,
    receiving: Option<Direction>,
    sending: Option<Direction>,
    /// bytes received that do not make a whole record yet
    records: Vec<u8>,
    /// handshake bytes that do not make a whole message yet
    messages: Vec<u8>,
    /// application data received
    data: Vec<u8>,
    /// to be sent
    out: Vec<u8>,
}

impl Client {
    /// Starts a connection to `host`; `random` must be secret random bytes.
    /// The ClientHello is then in `output`.
    pub fn new(host: &str, random: &[u8; 160], now: Now, anchors: &'static [Anchor]) -> Client {
        let (mlkem_public, mlkem_secret) = mlkem::key_pair(random[..64].try_into().unwrap());
        let x25519: [u8; 32] = random[64..96].try_into().unwrap();
        let mut c = Client {
            host: String::from(host),
            now,
            anchors,
            state: State::ServerHello,
            session: random[128..160].try_into().unwrap(),
            x25519,
            mlkem: mlkem_secret,
            transcript: Vec::new(),
            handshake_secret: [0; 32],
            client_hs: [0; 32],
            server_hs: [0; 32],
            server_key: None,
            receiving: None,
            sending: None,
            records: Vec::new(),
            messages: Vec::new(),
            data: Vec::new(),
            out: Vec::new(),
        };
        let share = [&mlkem_public[..], &x25519_public(&x25519)].concat();
        let extensions = [
            extension(0, &with_length(2, &[&[0u8][..], &with_length(2, host.as_bytes())].concat())), // server_name
            extension(10, &with_length(2, &X25519MLKEM768.to_be_bytes())), // supported_groups
            extension(13, &with_length(2, &RSA_PSS_RSAE_SHA256.to_be_bytes())), // signature_algorithms
            extension(50, &with_length(2, &[RSA_PKCS1_SHA256.to_be_bytes(), RSA_PSS_RSAE_SHA256.to_be_bytes()].concat())), // ..._cert
            extension(16, &with_length(2, &with_length(1, b"http/1.1"))), // ALPN
            extension(43, &with_length(1, &0x0304u16.to_be_bytes())), // supported_versions
            extension(51, &with_length(2, &[&X25519MLKEM768.to_be_bytes()[..], &with_length(2, &share)].concat())), // key_share
        ]
        .concat();
        let body = [
            &[3, 3][..],
            &random[96..128],
            &with_length(1, &c.session),
            &with_length(2, &CHACHA20_POLY1305_SHA256.to_be_bytes()),
            &[1, 0],
            &with_length(2, &extensions),
        ]
        .concat();
        let hello = [&[CLIENT_HELLO][..], &with_length(3, &body)].concat();
        c.transcript.extend_from_slice(&hello);
        c.out.extend_from_slice(&[HANDSHAKE, 3, 1]);
        c.out.extend_from_slice(&with_length(2, &hello));
        c
    }

    /// What is to be sent now.
    pub fn output(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.out)
    }

    pub fn connected(&self) -> bool {
        self.state == State::Connected
    }

    /// The server has closed the connection (close_notify).
    pub fn closed(&self) -> bool {
        self.state == State::Closed
    }

    /// Application data received so far.
    pub fn read(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.data)
    }

    /// Queues application data to be sent.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.state != State::Connected {
            return Err("the connection is not open");
        }
        for piece in data.chunks(MAX_RECORD) {
            self.seal(APPLICATION, piece);
        }
        Ok(())
    }

    fn seal(&mut self, kind: u8, body: &[u8]) {
        let Some(d) = self.sending.as_mut() else { return };
        let inner = [body, &[kind]].concat();
        let header = [APPLICATION, 3, 3, ((inner.len() + 16) >> 8) as u8, (inner.len() + 16) as u8];
        let nonce = d.nonce();
        let sealed = aead_seal(&d.key, &nonce, &header, &inner);
        self.out.extend_from_slice(&header);
        self.out.extend_from_slice(&sealed);
    }

    /// Takes bytes from the server.
    pub fn input(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.records.extend_from_slice(bytes);
        while self.records.len() >= 5 && self.state != State::Closed {
            let len = (self.records[3] as usize) << 8 | self.records[4] as usize;
            if len > MAX_RECORD + 256 {
                return Err("a record from the server is too long");
            }
            if self.records.len() < 5 + len {
                break;
            }
            let record: Vec<u8> = self.records.drain(..5 + len).collect();
            self.record(&record)?;
        }
        Ok(())
    }

    fn record(&mut self, record: &[u8]) -> Result<(), Error> {
        let (header, body) = record.split_at(5);
        let kind = header[0];
        if kind == CHANGE_CIPHER_SPEC && self.state != State::Connected {
            return Ok(()); // (sent for middleboxes; means nothing)
        }
        let Some(d) = self.receiving.as_mut() else {
            return match kind {
                HANDSHAKE => self.handshake_bytes(body),
                ALERT => Err("the server refused the connection (alert)"),
                _ => Err("unexpected record from the server"),
            };
        };
        if kind != APPLICATION {
            return Err("unencrypted record after the keys were agreed");
        }
        let nonce = d.nonce();
        let mut inner = aead_open(&d.key, &nonce, header, body).ok_or("a record from the server was changed on the way")?;
        while inner.last() == Some(&0) {
            inner.pop();
        }
        let kind = inner.pop().ok_or("an empty record")?;
        match kind {
            HANDSHAKE => self.handshake_bytes(&inner),
            APPLICATION if self.state == State::Connected => {
                self.data.extend_from_slice(&inner);
                Ok(())
            }
            ALERT if inner.get(1) == Some(&0) => {
                self.state = State::Closed;
                Ok(())
            }
            ALERT => Err("the server ended the connection with an error (alert)"),
            _ => Err("unexpected record from the server"),
        }
    }

    fn handshake_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.messages.extend_from_slice(bytes);
        while self.messages.len() >= 4 {
            let len = (self.messages[1] as usize) << 16 | (self.messages[2] as usize) << 8 | self.messages[3] as usize;
            if len > 1 << 16 {
                return Err("a handshake message from the server is too long");
            }
            if self.messages.len() < 4 + len {
                break;
            }
            let message: Vec<u8> = self.messages.drain(..4 + len).collect();
            self.message(&message)?;
        }
        Ok(())
    }

    fn message(&mut self, message: &[u8]) -> Result<(), Error> {
        let kind = message[0];
        let mut r = Reader(&message[4..]);
        match (self.state, kind) {
            (State::ServerHello, SERVER_HELLO) => {
                self.transcript.extend_from_slice(message);
                self.server_hello(&mut r)
            }
            (State::EncryptedExtensions, ENCRYPTED_EXTENSIONS) => {
                self.transcript.extend_from_slice(message);
                self.state = State::Certificate;
                Ok(())
            }
            (State::Certificate, CERTIFICATE) => {
                self.transcript.extend_from_slice(message);
                if !r.piece(1)?.is_empty() {
                    return Err("unexpected certificate context");
                }
                let mut list = Reader(r.piece(3)?);
                let mut certs = Vec::new();
                while !list.0.is_empty() {
                    certs.push(list.piece(3)?);
                    list.piece(2)?;
                }
                self.server_key = Some(x509::verify(&certs, &self.host, self.now, self.anchors)?);
                self.state = State::CertificateVerify;
                Ok(())
            }
            (State::CertificateVerify, CERTIFICATE_VERIFY) => {
                if r.number(2)? != RSA_PSS_RSAE_SHA256 as usize {
                    return Err("the server signed with another method");
                }
                let signature = r.piece(2)?;
                let signed = [&[0x20u8; 64][..], b"TLS 1.3, server CertificateVerify\0", &sha256(&self.transcript)].concat();
                let key = self.server_key.as_ref().ok_or("no certificate")?;
                if !rsa::verify_pss_sha256(key, &sha256(&signed), signature) {
                    return Err("the server's signature does not match its certificate");
                }
                self.transcript.extend_from_slice(message);
                self.state = State::Finished;
                Ok(())
            }
            (State::Finished, FINISHED) => {
                let key = expand_label(&self.server_hs, "finished", &[], 32);
                if !same(&hmac(&key, &[&sha256(&self.transcript)]), r.bytes(32)?) {
                    return Err("the server's Finished does not match");
                }
                self.transcript.extend_from_slice(message);
                self.finish();
                Ok(())
            }
            (State::Connected, NEW_SESSION_TICKET) => Ok(()),
            (State::Connected, KEY_UPDATE) => {
                let requested = r.number(1)? == 1;
                let next = self.receiving.as_ref().map(Direction::next);
                self.receiving = next;
                if requested {
                    self.seal(HANDSHAKE, &[KEY_UPDATE, 0, 0, 1, 0]);
                    let next = self.sending.as_ref().map(Direction::next);
                    self.sending = next;
                }
                Ok(())
            }
            _ => Err("unexpected handshake message from the server"),
        }
    }

    fn server_hello(&mut self, r: &mut Reader) -> Result<(), Error> {
        r.bytes(2)?;
        if r.bytes(32)? == RETRY {
            return Err("the server wants another key exchange (it may not do X25519MLKEM768)");
        }
        if r.piece(1)? != self.session {
            return Err("unexpected ServerHello");
        }
        if r.number(2)? != CHACHA20_POLY1305_SHA256 as usize || r.number(1)? != 0 {
            return Err("the server chose another cipher");
        }
        let mut exts = Reader(r.piece(2)?);
        let (mut version, mut share) = (false, None);
        while !exts.0.is_empty() {
            let kind = exts.number(2)?;
            let mut body = Reader(exts.piece(2)?);
            match kind {
                43 => version = body.number(2)? == 0x0304,
                51 => {
                    if body.number(2)? != X25519MLKEM768 as usize {
                        return Err("the server chose another key exchange");
                    }
                    share = Some(body.piece(2)?);
                }
                _ => {}
            }
        }
        if !version {
            return Err("the server does not do TLS 1.3");
        }
        let share = share.ok_or("no key share from the server")?;
        if share.len() != mlkem::CIPHERTEXT + 32 {
            return Err("a key share of the wrong size");
        }
        let (ciphertext, theirs) = share.split_at(mlkem::CIPHERTEXT);
        let pq = mlkem::decapsulate(&self.mlkem, ciphertext).ok_or("bad ML-KEM ciphertext")?;
        let classic = x25519(&self.x25519, theirs.try_into().unwrap());
        if classic == [0; 32] {
            return Err("bad X25519 share");
        }
        let shared = [pq, classic].concat();
        self.mlkem.fill(0);
        self.x25519.fill(0);

        let early = extract(&[0; 32], &[0; 32]);
        self.handshake_secret = extract(&derived(&early), &shared);
        let hash = sha256(&self.transcript);
        self.client_hs = expand_label(&self.handshake_secret, "c hs traffic", &hash, 32);
        self.server_hs = expand_label(&self.handshake_secret, "s hs traffic", &hash, 32);
        self.receiving = Some(Direction::new(self.server_hs));
        self.state = State::EncryptedExtensions;
        Ok(())
    }

    fn finish(&mut self) {
        let master = extract(&derived(&self.handshake_secret), &[0; 32]);
        let hash = sha256(&self.transcript);
        let client_ap = expand_label(&master, "c ap traffic", &hash, 32);
        let server_ap = expand_label(&master, "s ap traffic", &hash, 32);
        // our Finished, after a ChangeCipherSpec for middleboxes
        self.out.extend_from_slice(&[CHANGE_CIPHER_SPEC, 3, 3, 0, 1, 1]);
        self.sending = Some(Direction::new(self.client_hs));
        let key = expand_label(&self.client_hs, "finished", &[], 32);
        let verify = hmac(&key, &[&hash]);
        self.seal(HANDSHAKE, &[&[FINISHED, 0, 0, 32][..], &verify].concat());
        self.receiving = Some(Direction::new(server_ap));
        self.sending = Some(Direction::new(client_ap));
        self.handshake_secret.fill(0);
        self.state = State::Connected;
    }

    /// A close_notify alert, to send before closing.
    pub fn close(&mut self) {
        if self.state == State::Connected {
            self.seal(ALERT, &[1, 0]);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    fn now() -> Now {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        Now { seconds: t as i64, known: true }
    }

    fn random() -> [u8; 160] {
        let mut r = [0u8; 160];
        std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut r).unwrap();
        r
    }

    /// One GET over a fresh connection; the reply's first line.
    fn get(addr: &str, host: &str, anchors: &'static [Anchor]) -> Result<String, Error> {
        let mut s = TcpStream::connect(addr).map_err(|_| "connect")?;
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut c = Client::new(host, &random(), now(), anchors);
        let mut buf = [0u8; 8192];
        let mut sent = false;
        let mut reply = Vec::new();
        loop {
            s.write_all(&c.output()).unwrap();
            if c.connected() && !sent {
                c.write(format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes())?;
                s.write_all(&c.output()).unwrap();
                sent = true;
            }
            reply.extend(c.read());
            if reply.windows(2).any(|w| w == b"\r\n") || c.closed() {
                break;
            }
            let n = s.read(&mut buf).map_err(|_| "read")?;
            if n == 0 {
                break;
            }
            c.input(&buf[..n])?;
        }
        let line = reply.split(|&b| b == b'\r').next().unwrap_or(&[]);
        Ok(String::from_utf8_lossy(line).into_owned())
    }

    /// The real API, over the internet: `make test-host-online`.
    #[test]
    #[ignore]
    fn online_api_anthropic_com() {
        let line = get("api.anthropic.com:443", "api.anthropic.com", crate::roots::ANCHORS).unwrap();
        assert!(line.starts_with("HTTP/1.1 "), "{line}");
        // the name is checked
        let mut s = TcpStream::connect("api.anthropic.com:443").unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut c = Client::new("anthropic.com", &random(), now(), crate::roots::ANCHORS);
        s.write_all(&c.output()).unwrap();
        let mut buf = [0u8; 8192];
        let mut failed = None;
        while failed.is_none() {
            let n = s.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            failed = c.input(&buf[..n]).err();
        }
        assert!(failed.is_some() && !c.connected());
    }

    /// Against `openssl s_server` (OpenSSL 3.5 or later, for ML-KEM) with
    /// certificates made here: `make test-host-online`.
    #[test]
    #[ignore]
    fn against_openssl() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("tomos-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |script: &str| {
            let ok = Command::new("sh").arg("-c").arg(script).current_dir(&dir).stderr(Stdio::null()).stdout(Stdio::null()).status().unwrap();
            assert!(ok.success(), "{script}");
        };
        sh("openssl req -x509 -newkey rsa:3072 -nodes -keyout ca.key -out ca.pem -days 2 -subj /CN=test-root -sha256 \
              -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign
            openssl req -newkey rsa:2048 -nodes -keyout rsa.key -out rsa.csr -subj /CN=localhost
            openssl x509 -req -in rsa.csr -CA ca.pem -CAkey ca.key -out rsa.pem -days 1 -sha256 \
              -extfile /dev/stdin <<EOF
subjectAltName=DNS:localhost
basicConstraints=CA:FALSE
EOF
            openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout ec.key -out ec.csr -subj /CN=localhost
            openssl x509 -req -in ec.csr -CA ca.pem -CAkey ca.key -out ec.pem -days 1 -sha256 \
              -extfile /dev/stdin <<EOF
subjectAltName=DNS:localhost
EOF
            openssl x509 -in ca.pem -outform DER -out ca.der");
        let ca = std::fs::read(dir.join("ca.der")).unwrap();
        let root = x509::parse(&ca).unwrap();
        let anchor = Anchor { subject: root.subject.to_vec().leak(), n: root.key.n.clone().leak(), e: root.key.e };
        let anchors: &'static [Anchor] = Box::leak(Box::new([anchor]));

        let serve = |port: u16, extra: &str| {
            let args = format!(
                "exec openssl s_server -quiet -accept {port} -www -tls1_3 -ciphersuites TLS_CHACHA20_POLY1305_SHA256 {extra}"
            );
            let child = Command::new("sh").arg("-c").arg(args).current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            std::thread::sleep(Duration::from_millis(700));
            child
        };
        let cases: [(&str, Result<(), ()>); 4] = [
            ("-cert rsa.pem -key rsa.key -groups X25519MLKEM768", Ok(())),
            ("-cert rsa.pem -key rsa.key -groups X25519", Err(())),
            ("-cert ec.pem -key ec.key -groups X25519MLKEM768", Err(())),
            ("-cert rsa.pem -key rsa.key -groups X25519MLKEM768 -sigalgs rsa_pss_rsae_sha384", Err(())),
        ];
        for (i, (extra, want)) in cases.iter().enumerate() {
            let port = 24433 + i as u16;
            let mut server = serve(port, extra);
            let got = get(&format!("127.0.0.1:{port}"), "localhost", anchors);
            let _ = server.kill();
            let _ = server.wait();
            match want {
                Ok(()) => assert!(got.as_deref().is_ok_and(|l| l.starts_with("HTTP/1.0 200")), "{extra}: {got:?}"),
                Err(()) => assert!(got.is_err(), "{extra}: {got:?}"),
            }
        }
        // the right server, but another name
        let mut server = serve(24440, "-cert rsa.pem -key rsa.key -groups X25519MLKEM768");
        let got = get("127.0.0.1:24440", "otherhost", anchors);
        let _ = server.kill();
        let _ = server.wait();
        assert_eq!(got, Err("the certificate is for another name"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hello_is_well_formed() {
        let mut c = Client::new("example.com", &[3; 160], Now { seconds: 0, known: false }, &[]);
        let out = c.output();
        assert_eq!(&out[..3], &[HANDSHAKE, 3, 1]);
        assert_eq!(((out[3] as usize) << 8 | out[4] as usize) + 5, out.len());
        assert_eq!(out[5], CLIENT_HELLO);
        assert!(out.windows(11).any(|w| w == b"example.com"));
        assert!(out.windows(2).any(|w| w == X25519MLKEM768.to_be_bytes()));
        // the client takes nothing it did not ask for
        let mut c = Client::new("example.com", &[3; 160], Now { seconds: 0, known: false }, &[]);
        let mut hello = [SERVER_HELLO, 0, 0, 40, 3, 3].to_vec();
        hello.extend_from_slice(&RETRY);
        hello.extend_from_slice(&[0; 6]);
        let record = [&[HANDSHAKE, 3, 3, 0, hello.len() as u8][..], &hello].concat();
        assert!(c.input(&record).is_err());
        assert!(c.write(b"x").is_err());
    }

    #[test]
    fn expand_label_lengths() {
        let k = expand_label(&[1; 32], "iv", &[], 12);
        assert!(k[12..].iter().all(|&b| b == 0));
        assert_ne!(expand_label(&[1; 32], "key", &[], 32), expand_label(&[1; 32], "iv", &[], 32));
    }
}

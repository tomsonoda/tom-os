// SPDX-License-Identifier: GPL-2.0-only
//! HTTP/1.1 client: one POST per connection, plain or over TLS, Content-Length
//! or chunked reply.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use crate::net::NetError;
use crate::{tcp, tls, x509};

/// What the current (or last) request is doing, for status and error text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    Sending,
    Waiting,
    Receiving,
}

static PHASE: AtomicU8 = AtomicU8::new(0);

fn set_phase(p: Phase) {
    PHASE.store(p as u8, Ordering::Relaxed);
}

/// For requests that do not go through this client: the request is out.
#[allow(dead_code)]
pub fn waiting() {
    set_phase(Phase::Waiting);
}

pub fn reset_phase() {
    set_phase(Phase::Connecting);
    EVENTS.store(0, Ordering::Relaxed);
}

/// How many server-sent events (lines "data:") the reply being received
/// has brought so far: of a streamed answer, about the number of tokens.
static EVENTS: AtomicUsize = AtomicUsize::new(0);

pub fn events() -> usize {
    EVENTS.load(Ordering::Relaxed)
}

pub fn phase() -> Phase {
    match PHASE.load(Ordering::Relaxed) {
        1 => Phase::Sending,
        2 => Phase::Waiting,
        3 => Phase::Receiving,
        _ => Phase::Connecting,
    }
}

impl Phase {
    pub fn text(self) -> &'static str {
        match self {
            Phase::Connecting => "connecting",
            Phase::Sending => "sending the request",
            Phase::Waiting => "waiting for the reply",
            Phase::Receiving => "receiving the reply",
        }
    }
}

/// The value of a header (case-insensitive name) in the header block.
fn header<'a>(head: &'a [u8], name: &str) -> Option<&'a [u8]> {
    for line in head.split(|&b| b == b'\n') {
        let Some(colon) = line.iter().position(|&b| b == b':') else { continue };
        if line[..colon].eq_ignore_ascii_case(name.as_bytes()) {
            let v = &line[colon + 1..];
            let start = v.iter().position(|&b| b != b' ').unwrap_or(v.len());
            let end = v.iter().rposition(|&b| b != b'\r' && b != b' ').map_or(start, |e| e + 1);
            return Some(&v[start..end.max(start)]);
        }
    }
    None
}

/// Decodes a chunked body; the flag says whether the final chunk was seen.
fn dechunk(mut p: &[u8]) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    loop {
        let Some(eol) = p.iter().position(|&b| b == b'\n') else { return (out, false) };
        let digits: Vec<u8> = p[..eol].iter().copied().take_while(|b| b.is_ascii_hexdigit()).collect();
        let size = core::str::from_utf8(&digits).ok().and_then(|d| usize::from_str_radix(d, 16).ok()).unwrap_or(0);
        p = &p[eol + 1..];
        if size == 0 {
            return (out, true);
        }
        if p.len() < size + 2 {
            return (out, false);
        }
        out.extend_from_slice(&p[..size]);
        p = &p[size + 2..];
    }
}

struct Connection;

impl Drop for Connection {
    fn drop(&mut self) {
        tcp::close();
        BUSY.store(false, Ordering::Relaxed);
    }
}

static BUSY: AtomicBool = AtomicBool::new(false);

/// Where a request goes.
pub enum Target<'a> {
    /// plain HTTP
    Plain { ip: u32, port: u16 },
    /// HTTPS to the server of this name (see tls.rs for what is accepted)
    Tls { host: &'a str, ip: u32, port: u16 },
}

/// The bytes on the connection: as they are, or through TLS.
struct Wire {
    tls: Option<tls::Client>,
    buf: Vec<u8>,
}

impl Wire {
    fn send(&mut self, data: &[u8]) -> Result<(), NetError> {
        match &mut self.tls {
            None => tcp::send(data),
            Some(c) => {
                c.write(data).map_err(NetError::Tls)?;
                tcp::send(&c.output())
            }
        }
    }

    /// The next bytes received; empty when the server has closed.
    fn recv(&mut self, timeout_ms: u64) -> Result<Vec<u8>, NetError> {
        loop {
            let Some(c) = &mut self.tls else {
                let n = tcp::recv(&mut self.buf, timeout_ms)?;
                return Ok(self.buf[..n].to_vec());
            };
            let data = c.read();
            if !data.is_empty() || c.closed() {
                return Ok(data);
            }
            let n = tcp::recv(&mut self.buf, timeout_ms)?;
            if n == 0 {
                return Ok(Vec::new());
            }
            c.input(&self.buf[..n]).map_err(NetError::Tls)?;
            let out = c.output();
            if !out.is_empty() {
                tcp::send(&out)?;
            }
        }
    }

    /// The TLS handshake.
    fn start_tls(&mut self, host: &str) -> Result<(), NetError> {
        let random = crate::random::secret::<160>().ok_or(NetError::Tls("no source of random numbers for the keys"))?;
        let now = crate::cpu::unix_time() as i64;
        let built = BUILT as i64;
        let when = x509::Now { seconds: now.max(built), known: now >= built };
        let mut c = tls::Client::new(host, &random, when, crate::roots::ANCHORS);
        tcp::send(&c.output())?;
        while !c.connected() {
            let n = tcp::recv(&mut self.buf, 15_000)?;
            if n == 0 {
                return Err(NetError::Tls("the server closed the connection during the TLS handshake"));
            }
            c.input(&self.buf[..n]).map_err(NetError::Tls)?;
            let out = c.output();
            if !out.is_empty() {
                tcp::send(&out)?;
            }
        }
        self.tls = Some(c);
        Ok(())
    }
}

/// When this kernel was built (seconds since 1970, to the day), the
/// earliest the time can be when the machine has no clock.
const BUILT: u64 = match option_env!("TOMOS_BUILT") {
    Some(s) => {
        let b = s.as_bytes();
        let mut v = 0u64;
        let mut i = 0;
        while i < b.len() {
            v = v * 10 + (b[i] - b'0') as u64;
            i += 1;
        }
        v
    }
    None => 1_796_428_800, // 2026-12-05
};

/// Replies larger than this are refused.
const MAX_REPLY: usize = 64 << 20;

/// POSTs a JSON body and returns the status and the decoded response body,
/// or the network error.
pub fn post_json(ip: u32, port: u16, path: &str, body: &[u8], timeout_ms: u64) -> Result<(i32, Vec<u8>), NetError> {
    post(Target::Plain { ip, port }, path, &[], body, timeout_ms)
}

/// POSTs a JSON body with extra header lines (each ending in CRLF) and
/// returns the status and the decoded response body.
pub fn post(target: Target, path: &str, headers: &[u8], body: &[u8], timeout_ms: u64) -> Result<(i32, Vec<u8>), NetError> {
    // one connection at a time: the TCP layer has a single socket
    if BUSY.swap(true, Ordering::Relaxed) {
        return Err(NetError::Busy);
    }
    set_phase(Phase::Connecting);
    let (ip, port, host) = match target {
        Target::Plain { ip, port } => (ip, port, None),
        Target::Tls { host, ip, port } => (ip, port, Some(host)),
    };
    if let Err(e) = tcp::connect(ip, port, 5000) {
        BUSY.store(false, Ordering::Relaxed);
        return Err(e);
    }
    let _conn = Connection; // closes the socket on every way out
    let mut wire = Wire { tls: None, buf: alloc::vec![0u8; 16384] };
    let shown = match host {
        Some(h) => {
            wire.start_tls(h)?;
            if port == 443 { String::from(h) } else { format!("{h}:{port}") }
        }
        None => format!("{}.{}.{}.{}:{port}", ip >> 24, (ip >> 16) & 255, (ip >> 8) & 255, ip & 255),
    };

    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {shown}\r\nUser-Agent: tom-os/0.1\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    set_phase(Phase::Sending);
    let request = [head.as_bytes(), headers, b"\r\n", body].concat();
    wire.send(&request)?;
    drop(request);

    set_phase(Phase::Waiting);
    let mut raw: Vec<u8> = Vec::new();
    let mut head_len = 0;
    let mut content_len: Option<usize> = None;
    let mut chunked = false;
    loop {
        let got = wire.recv(timeout_ms)?;
        if got.is_empty() {
            break;
        }
        // (an event cut in two between pieces is counted with the next one)
        let from = raw.len().saturating_sub(5);
        raw.extend_from_slice(&got);
        EVENTS.fetch_add(raw[from..].windows(6).filter(|w| *w == b"\ndata:").count(), Ordering::Relaxed);
        if raw.len() > MAX_REPLY {
            return Err(NetError::Protocol);
        }
        if head_len == 0 {
            let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            head_len = sep + 4;
            let head = &raw[..head_len];
            content_len = header(head, "content-length")
                .and_then(|v| core::str::from_utf8(v).ok())
                .and_then(|v| v.trim().parse().ok());
            chunked = header(head, "transfer-encoding").is_some_and(|v| v.len() >= 7 && v[..7].eq_ignore_ascii_case(b"chunked"));
        }
        let body = &raw[head_len..];
        // Servers may send whitespace while they wait (keep-alive); the reply
        // proper starts with the JSON object.
        if body.contains(&b'{') {
            set_phase(Phase::Receiving);
        }
        let done = if chunked { dechunk(body).1 } else { content_len.is_some_and(|l| body.len() >= l) };
        if done {
            break;
        }
    }
    if let Some(c) = &mut wire.tls {
        c.close();
        let _ = tcp::send(&c.output());
    }

    if head_len == 0 || raw.len() < 12 || !raw.starts_with(b"HTTP/") {
        return Err(NetError::Protocol);
    }
    let status = core::str::from_utf8(&raw[9..12]).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let body = &raw[head_len..];
    let decoded = if chunked {
        dechunk(body).0
    } else {
        body[..content_len.map_or(body.len(), |l| l.min(body.len()))].to_vec()
    };
    Ok((status, decoded))
}

//! The Arc cookie import (UsageService.swift, `sessionKeyFromArc`): claude.ai's
//! `sessionKey` read from the running Arc over its DevTools port, because
//! Arc is the browser that stays logged in to claude.ai, so its cookie is
//! the current one.
//!
//! The steps: GET `http://localhost:9222/json/version` (3 s timeout, status
//! not checked), take `webSocketDebuggerUrl`, open that websocket (messages
//! up to 64 MB, since the full cookie jar exceeds URLSession's 1 MB
//! default), send `{"id":1,"method":"Storage.getCookies"}`, and read
//! messages until one decodes as the reply with id 1. Any error gives None.
//!
//! The decisions are plain functions ([`websocket_url`], [`reply`]); the
//! effect is [`ArcCookieSource`], whose real implementation [`DevTools`] is
//! written over `std::net` (an HTTP/1.1 GET and a websocket client), so no
//! dependency is added.

use super::usage_models::{double, if_present, input, object, required, string, DecodeError, R};
use crate::log;
use crate::procs::json_int;
use crate::vault::access::base64_opt;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// `localhost`, not 127.0.0.1: Arc binds the port to [::1] only.
pub const HOST: &str = "localhost";
pub const PORT: u16 = 9222;
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(3);
/// URLSession's default request timeout, which governs the websocket.
pub const SOCKET_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_MESSAGE: usize = 64 << 20;
pub const REQUEST: &str = r#"{"id":1,"method":"Storage.getCookies"}"#;

/// The source of Arc's current claude.ai `sessionKey`.
pub trait ArcCookieSource {
    fn session_key(&self) -> Option<String>;
}

/// The websocket URL in `/json/version`'s body (Swift's `Version`).
/// `URL(string:)` refuses an empty string; any other string is kept here,
/// and a URL the client cannot open fails later the same way (None).
pub fn websocket_url(body: &[u8]) -> Option<String> {
    let v = input(body).ok()?;
    let url = required(object(&v).ok()?, "webSocketDebuggerUrl", string).ok()?;
    (!url.is_empty()).then_some(url)
}

/// What one websocket message means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not the reply: it failed to decode, or its id is not 1. Keep reading.
    Skip,
    /// The reply: the cookie, or None when it has no result or no matching
    /// cookie.
    Answer(Option<String>),
}

struct Cookie {
    name: String,
    value: String,
    domain: String,
    expires: f64,
}

fn int(v: &Value) -> R<i64> {
    json_int(v).ok_or(DecodeError::Format)
}

fn cookie(v: &Value) -> R<Cookie> {
    let o = object(v)?;
    Ok(Cookie {
        name: required(o, "name", string)?,
        value: required(o, "value", string)?,
        domain: required(o, "domain", string)?,
        expires: required(o, "expires", double)?,
    })
}

fn cookies(v: &Value) -> R<Vec<Cookie>> {
    let o = object(v)?;
    required(o, "cookies", |v| v.as_array().ok_or(DecodeError::Format)?.iter().map(cookie).collect())
}

/// One message read as Swift's `Reply` (`try?`, then `id == 1`).
///
/// Kept from Swift: one cookie that lacks a field (or has a wrong type)
/// fails the whole reply, which is then skipped like any other message,
/// so the read waits on until the socket times out or closes.
pub fn reply(body: &[u8]) -> Verdict {
    let parsed = (|| -> R<(Option<i64>, Option<Vec<Cookie>>)> {
        let v = input(body)?;
        let o = object(&v)?;
        Ok((if_present(o, "id", int)?, if_present(o, "result", cookies)?))
    })();
    let Ok((Some(1), result)) = parsed else { return Verdict::Skip };
    Verdict::Answer(result.and_then(|cs| pick(&cs)))
}

/// The claude.ai `sessionKey` that expires last. Swift's `max(by:)` keeps
/// the first of equal maxima (it replaces only on a strictly greater
/// element), which `Iterator::max_by` does not, so the loop is written out.
fn pick(cs: &[Cookie]) -> Option<String> {
    let mut best: Option<&Cookie> = None;
    for c in cs.iter().filter(|c| c.name == "sessionKey" && c.domain.ends_with("claude.ai")) {
        if best.is_none_or(|b| b.expires < c.expires) {
            best = Some(c);
        }
    }
    best.map(|c| c.value.clone())
}

/// Arc's DevTools endpoint.
pub struct DevTools {
    pub host: String,
    pub port: u16,
}

impl Default for DevTools {
    fn default() -> Self {
        Self { host: HOST.into(), port: PORT }
    }
}

impl ArcCookieSource for DevTools {
    fn session_key(&self) -> Option<String> {
        self.read_key().unwrap_or_else(|e| {
            log::private("UsageService", log::Level::Info, &format!("Arc cookie read failed: {e}"));
            None
        })
    }
}

impl DevTools {
    fn read_key(&self) -> IoResult<Option<String>> {
        let body = http_get(&self.host, self.port, "/json/version", VERSION_TIMEOUT)?;
        let url = websocket_url(&body).ok_or_else(|| std::io::Error::other("no websocket URL in the version"))?;
        let mut socket = WebSocket::connect(&url, SOCKET_TIMEOUT)?;
        let key = (|| {
            socket.send_text(REQUEST.as_bytes())?;
            loop {
                if let Verdict::Answer(key) = reply(&socket.receive()?) {
                    return Ok(key);
                }
            }
        })();
        // Swift's `defer { socket.cancel(with: .normalClosure) }`, on every
        // path once the socket is open, an error's included.
        let _ = socket.close();
        key
    }
}

type IoResult<T> = std::io::Result<T>;

fn fail<T>(why: &str) -> IoResult<T> {
    Err(std::io::Error::other(why.to_string()))
}

/// Connects to the first address of `host` that answers within `timeout`.
fn connect(host: &str, port: u16, timeout: Duration) -> IoResult<TcpStream> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    let mut last = std::io::Error::other("no address");
    for a in addrs {
        match TcpStream::connect_timeout(&a, timeout) {
            Ok(s) => {
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
                return Ok(s);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Reads a header block up to the blank line: the status code and the
/// headers with lowercased names.
fn read_head(r: &mut impl BufRead) -> IoResult<(u16, Vec<(String, String)>)> {
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status = line.split_whitespace().nth(1).and_then(|s| s.parse().ok());
    let Some(status) = status else { return fail("bad status line") };
    let mut headers = vec![];
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return fail("headers cut short");
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            return Ok((status, headers));
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// A plain HTTP/1.1 GET; the body whatever the status (Swift ignores the
/// response). Reads Content-Length, chunked, or up to the close.
pub fn http_get(host: &str, port: u16, path: &str, timeout: Duration) -> IoResult<Vec<u8>> {
    let mut s = connect(host, port, timeout)?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: */*\r\nConnection: close\r\n\r\n")?;
    let mut r = BufReader::new(s);
    let (_, headers) = read_head(&mut r)?;
    let mut body = vec![];
    if header(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut size = String::new();
            r.read_line(&mut size)?;
            let n = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16).or_else(|_| fail("bad chunk"))?;
            if n == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + n, 0);
            r.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf)?;
        }
    } else if let Some(n) = header(&headers, "content-length").and_then(|v| v.parse::<usize>().ok()) {
        body.resize(n, 0);
        r.read_exact(&mut body)?;
    } else {
        r.read_to_end(&mut body)?;
    }
    Ok(body)
}

/// `ws://host[:port]/path` split into its parts. `wss` is not supported
/// here (DevTools serves plain `ws` on localhost); such a URL fails, which
/// the import reads as no cookie.
pub fn split_ws_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("ws://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = if let Some(end) = authority.strip_prefix('[').and_then(|a| a.find(']')) {
        let host = &authority[..end + 2];
        let port = authority[end + 2..].strip_prefix(':');
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => 80,
    };
    (!host.is_empty()).then(|| (host.to_string(), port, path.to_string()))
}

/// The handshake answer a server must give for `key` (RFC 6455, 4.2.2).
pub fn accept_key(key: &str) -> String {
    base64_opt::encode(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()))
}

/// SHA-1 (FIPS 180-4), only for the websocket handshake check.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[4 * i..4 * i + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

/// Bytes for the handshake key and the frame masks. They need only be
/// unpredictable to a proxy (RFC 6455, 10.3), not secret: the clock's
/// nanoseconds, the process id and a counter, stirred by SplitMix64.
fn noise(n: usize) -> Vec<u8> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let mut x = t ^ (std::process::id() as u64) << 32 ^ COUNTER.fetch_add(0x9E3779B97F4A7C15, Ordering::Relaxed);
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        x = x.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        out.extend_from_slice(&(z ^ (z >> 31)).to_le_bytes());
    }
    out.truncate(n);
    out
}

/// A client websocket (RFC 6455), enough for one DevTools exchange.
pub struct WebSocket {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl WebSocket {
    pub fn connect(url: &str, timeout: Duration) -> IoResult<Self> {
        let Some((host, port, path)) = split_ws_url(url) else { return fail("not a ws URL") };
        let writer = connect(&host, port, timeout)?;
        let key = base64_opt::encode(&noise(16));
        let mut w = writer.try_clone()?;
        write!(
            w,
            "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )?;
        let mut reader = BufReader::new(writer.try_clone()?);
        let (status, headers) = read_head(&mut reader)?;
        // RFC 6455, 4.1: the client fails the connection unless the reply
        // upgrades to websocket and carries the right accept key, as
        // URLSession does.
        let upgrades = header(&headers, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
            && header(&headers, "connection").is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case("upgrade")));
        if status != 101 || !upgrades || header(&headers, "sec-websocket-accept") != Some(accept_key(&key).as_str()) {
            return fail("websocket handshake refused");
        }
        Ok(Self { reader, writer })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> IoResult<()> {
        let mut f = vec![0x80 | opcode];
        match payload.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n <= 0xFFFF => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        let mask = noise(4);
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.writer.write_all(&f)
    }

    pub fn send_text(&mut self, text: &[u8]) -> IoResult<()> {
        self.send_frame(0x1, text)
    }

    /// The next text or binary message, whole. Pings are answered, pongs
    /// skipped; a close, a masked frame, or a message over [`MAX_MESSAGE`],
    /// is an error.
    pub fn receive(&mut self) -> IoResult<Vec<u8>> {
        let mut message = vec![];
        loop {
            let mut head = [0u8; 2];
            self.reader.read_exact(&mut head)?;
            let fin = head[0] & 0x80 != 0;
            let opcode = head[0] & 0x0F;
            let masked = head[1] & 0x80 != 0;
            let len = match head[1] & 0x7F {
                126 => {
                    let mut b = [0u8; 2];
                    self.reader.read_exact(&mut b)?;
                    u16::from_be_bytes(b) as u64
                }
                127 => {
                    let mut b = [0u8; 8];
                    self.reader.read_exact(&mut b)?;
                    u64::from_be_bytes(b)
                }
                n => n as u64,
            };
            // RFC 6455, 5.1: a client fails the connection on a masked
            // frame from the server.
            if masked {
                return fail("masked server frame");
            }
            // Written as a subtraction so a declared length near u64::MAX
            // cannot overflow the check (message.len() never exceeds
            // MAX_MESSAGE, so the right side cannot underflow).
            if len > (MAX_MESSAGE - message.len()) as u64 {
                return fail("message too long");
            }
            let mut payload = vec![0u8; len as usize];
            self.reader.read_exact(&mut payload)?;
            match opcode {
                0x8 => return fail("closed"),
                0x9 => self.send_frame(0xA, &payload)?,
                0xA => {}
                0x0 | 0x1 | 0x2 => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return Ok(message);
                    }
                }
                _ => return fail("unknown opcode"),
            }
        }
    }

    /// A normal closure (status 1000).
    pub fn close(&mut self) -> IoResult<()> {
        self.send_frame(0x8, &1000u16.to_be_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn jar(cookies: &str) -> Vec<u8> {
        format!(r#"{{"id":1,"result":{{"cookies":[{cookies}]}}}}"#).into_bytes()
    }

    fn c(name: &str, value: &str, domain: &str, expires: &str) -> String {
        format!(r#"{{"name":"{name}","value":"{value}","domain":"{domain}","expires":{expires},"path":"/","httpOnly":true}}"#)
    }

    #[test]
    fn the_version_body_gives_its_websocket_url() {
        assert_eq!(
            websocket_url(br#"{"Browser":"Chrome/140","webSocketDebuggerUrl":"ws://localhost:9222/devtools/browser/x"}"#),
            Some("ws://localhost:9222/devtools/browser/x".into())
        );
        assert_eq!(websocket_url(br#"{"webSocketDebuggerUrl":""}"#), None);
        assert_eq!(websocket_url(br#"{"webSocketDebuggerUrl":3}"#), None);
        assert_eq!(websocket_url(b"<html>"), None);
    }

    #[test]
    fn the_reply_picks_the_claude_ai_session_key_that_expires_last() {
        let body = jar(&[
            c("sessionKey", "made-up-old", ".claude.ai", "1700000000"),
            c("sessionKey", "made-up-new", "claude.ai", "1800000000.5"),
            c("sessionKey", "made-up-other-site", ".example.com", "1900000000"),
            c("lastActiveOrg", "made-up-org", ".claude.ai", "1900000000"),
        ]
        .join(","));
        assert_eq!(reply(&body), Verdict::Answer(Some("made-up-new".into())));
    }

    #[test]
    fn equal_expiries_keep_the_first_cookie_as_swift_max_does() {
        let body = jar(&[c("sessionKey", "made-up-first", ".claude.ai", "-1"), c("sessionKey", "made-up-second", ".claude.ai", "-1")].join(","));
        assert_eq!(reply(&body), Verdict::Answer(Some("made-up-first".into())));
    }

    #[test]
    fn a_reply_without_a_result_or_a_match_answers_none() {
        assert_eq!(reply(br#"{"id":1,"error":{"code":-32601}}"#), Verdict::Answer(None));
        assert_eq!(reply(&jar(&c("other", "v", ".claude.ai", "1"))), Verdict::Answer(None));
        assert_eq!(reply(br#"{"id":1.0,"result":null}"#), Verdict::Answer(None));
    }

    #[test]
    fn other_ids_events_and_undecodable_replies_are_skipped() {
        assert_eq!(reply(br#"{"method":"Target.targetCreated","params":{}}"#), Verdict::Skip);
        assert_eq!(reply(br#"{"id":2,"result":{"cookies":[]}}"#), Verdict::Skip);
        assert_eq!(reply(br#"{"id":"1","result":{"cookies":[]}}"#), Verdict::Skip);
        assert_eq!(reply(b"not json"), Verdict::Skip);
        // One cookie without `expires` fails the whole reply.
        let broken = jar(&[c("sessionKey", "made-up", ".claude.ai", "1"), r#"{"name":"a","value":"b","domain":"c"}"#.into()].join(","));
        assert_eq!(reply(&broken), Verdict::Skip);
    }

    #[test]
    fn sha1_and_the_accept_key_match_the_published_examples() {
        let hex = |d: [u8; 20]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        // RFC 6455, section 1.3.
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn websocket_urls_split_into_host_port_and_path() {
        assert_eq!(split_ws_url("ws://localhost:9222/devtools/browser/ab"), Some(("localhost".into(), 9222, "/devtools/browser/ab".into())));
        assert_eq!(split_ws_url("ws://[::1]:9222/x"), Some(("[::1]".into(), 9222, "/x".into())));
        assert_eq!(split_ws_url("ws://host"), Some(("host".into(), 80, "/".into())));
        assert_eq!(split_ws_url("wss://host/x"), None);
        assert_eq!(split_ws_url("ws://host:port/x"), None);
    }

    fn server_frame(opcode: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
        let mut f = vec![if fin { 0x80 } else { 0 } | opcode];
        match payload.len() {
            n if n < 126 => f.push(n as u8),
            n if n <= 0xFFFF => {
                f.push(126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(payload);
        f
    }

    /// Reads one masked client frame: its opcode and payload. None once the
    /// client hangs up.
    fn client_frame(r: &mut impl Read) -> Option<(u8, Vec<u8>)> {
        let mut h = [0u8; 2];
        r.read_exact(&mut h).ok()?;
        assert!(h[1] & 0x80 != 0, "client frames are masked");
        let len = match h[1] & 0x7F {
            126 => {
                let mut b = [0u8; 2];
                r.read_exact(&mut b).ok()?;
                u16::from_be_bytes(b) as usize
            }
            n => n as usize,
        };
        let mut mask = [0u8; 4];
        r.read_exact(&mut mask).ok()?;
        let mut p = vec![0u8; len];
        r.read_exact(&mut p).ok()?;
        Some((h[0] & 0x0F, p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]).collect()))
    }

    /// A fake DevTools on 127.0.0.1: `/json/version`, then a websocket that
    /// checks the request and sends `script`'s frames. It reports what the
    /// client sent.
    fn fake_devtools(script: Vec<Vec<u8>>) -> (u16, thread::JoinHandle<Vec<(u8, Vec<u8>)>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            assert_eq!(line, "GET /json/version HTTP/1.1\r\n");
            while { line.clear(); r.read_line(&mut line).unwrap(); line != "\r\n" } {}
            let body = format!(r#"{{"webSocketDebuggerUrl":"ws://127.0.0.1:{port}/devtools/browser/made-up"}}"#);
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            drop((s, r));

            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            line.clear();
            r.read_line(&mut line).unwrap();
            assert_eq!(line, "GET /devtools/browser/made-up HTTP/1.1\r\n");
            let mut key = String::new();
            while {
                line.clear();
                r.read_line(&mut line).unwrap();
                line != "\r\n"
            } {
                if let Some(k) = line.strip_prefix("Sec-WebSocket-Key: ") {
                    key = k.trim().into();
                }
            }
            write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_key(&key)).unwrap();
            let mut seen = vec![client_frame(&mut r).unwrap()];
            for f in script {
                s.write_all(&f).unwrap();
            }
            // The pong and the close, as many as come before the client hangs up.
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            while let Some(f) = client_frame(&mut r) {
                let close = f.0 == 0x8;
                seen.push(f);
                if close {
                    break;
                }
            }
            seen
        });
        (port, h)
    }

    #[test]
    fn devtools_reads_the_cookie_past_events_pings_and_fragments() {
        let answer = jar(&c("sessionKey", "made-up-session", ".claude.ai", "1800000000"));
        let (a, b) = answer.split_at(10);
        let mut big = br#"{"method":"Network.event","params":{"pad":""#.to_vec();
        big.extend(std::iter::repeat_n(b'x', 70_000));
        big.extend_from_slice(b"\"}}");
        let (port, h) = fake_devtools(vec![
            server_frame(0x1, true, &big),
            server_frame(0x9, true, b"made-up-ping"),
            server_frame(0x1, true, br#"{"id":2,"result":{}}"#),
            server_frame(0x2, false, a),
            server_frame(0x0, true, b),
        ]);
        let key = DevTools { host: "127.0.0.1".into(), port }.session_key();
        assert_eq!(key, Some("made-up-session".into()));
        let seen = h.join().unwrap();
        assert_eq!(seen[0], (0x1, REQUEST.as_bytes().to_vec()));
        assert_eq!(seen[1], (0xA, b"made-up-ping".to_vec()));
        assert_eq!(seen[2], (0x8, 1000u16.to_be_bytes().to_vec()));
    }

    #[test]
    fn a_fragment_declaring_a_length_near_u64_max_is_refused_and_the_socket_closed() {
        // Past a first fragment, a length of u64::MAX overflowed the old sum
        // check (a panic in a debug build, a huge allocation in release).
        let mut huge = vec![0x00, 127];
        huge.extend_from_slice(&u64::MAX.to_be_bytes());
        let (port, h) = fake_devtools(vec![server_frame(0x1, false, b"made-up-start"), huge]);
        assert_eq!(DevTools { host: "127.0.0.1".into(), port }.session_key(), None);
        let seen = h.join().unwrap();
        assert_eq!(seen[1..], [(0x8, 1000u16.to_be_bytes().to_vec())]);
    }

    #[test]
    fn a_message_over_64_mb_in_total_is_refused() {
        let mut over = vec![0x80, 127];
        over.extend_from_slice(&((MAX_MESSAGE as u64) - 12).to_be_bytes());
        let (port, h) = fake_devtools(vec![server_frame(0x1, false, b"made-up-start"), over]);
        assert_eq!(DevTools { host: "127.0.0.1".into(), port }.session_key(), None);
        h.join().unwrap();
    }

    #[test]
    fn a_masked_frame_from_the_server_fails_the_read_and_the_client_still_closes() {
        let answer = jar(&c("sessionKey", "made-up-session", ".claude.ai", "1800000000"));
        let mut masked = vec![0x81, 0x80 | 126];
        masked.extend_from_slice(&(answer.len() as u16).to_be_bytes());
        masked.extend_from_slice(&[0, 0, 0, 0]);
        masked.extend_from_slice(&answer);
        let (port, h) = fake_devtools(vec![masked]);
        assert_eq!(DevTools { host: "127.0.0.1".into(), port }.session_key(), None);
        let seen = h.join().unwrap();
        assert_eq!(seen[1..], [(0x8, 1000u16.to_be_bytes().to_vec())]);
    }

    /// A server that answers one websocket handshake with status 101, the
    /// right accept key and `headers`.
    fn handshake_with(headers: &'static str) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut line, mut key) = (String::new(), String::new());
            while {
                line.clear();
                r.read_line(&mut line).unwrap();
                line != "\r\n"
            } {
                if let Some(k) = line.strip_prefix("Sec-WebSocket-Key: ") {
                    key = k.trim().into();
                }
            }
            write!(s, "HTTP/1.1 101 Switching Protocols\r\n{headers}Sec-WebSocket-Accept: {}\r\n\r\n", accept_key(&key)).unwrap();
        });
        port
    }

    #[test]
    fn a_handshake_must_upgrade_to_websocket() {
        let open = |headers| WebSocket::connect(&format!("ws://127.0.0.1:{}/x", handshake_with(headers)), Duration::from_secs(5)).is_ok();
        assert!(!open(""));
        assert!(!open("Connection: Upgrade\r\n"));
        assert!(!open("Upgrade: h2c\r\nConnection: Upgrade\r\n"));
        assert!(!open("Upgrade: websocket\r\nConnection: keep-alive\r\n"));
        assert!(open("upgrade: WebSocket\r\nconnection: keep-alive, Upgrade\r\n"));
    }

    #[test]
    fn devtools_gives_none_when_the_socket_closes_or_nothing_listens() {
        let (port, h) = fake_devtools(vec![server_frame(0x8, true, &1000u16.to_be_bytes())]);
        assert_eq!(DevTools { host: "127.0.0.1".into(), port }.session_key(), None);
        h.join().unwrap();

        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(DevTools { host: "127.0.0.1".into(), port: free }.session_key(), None);
    }

    #[test]
    fn http_get_reads_chunked_and_unframed_bodies() {
        for (head, raw) in [
            ("Transfer-Encoding: chunked\r\n", "5\r\nhello\r\n6;x=y\r\n world\r\n0\r\n\r\n"),
            ("", "hello world"),
        ] {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let (head, raw) = (head.to_string(), raw.to_string());
            let h = thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                while { line.clear(); r.read_line(&mut line).unwrap(); line != "\r\n" } {}
                write!(s, "HTTP/1.1 404 Not Found\r\n{head}\r\n{raw}").unwrap();
            });
            assert_eq!(http_get("127.0.0.1", port, "/json/version", VERSION_TIMEOUT).unwrap(), b"hello world");
            h.join().unwrap();
        }
    }
}

//! The hook receiver's HTTP/1.1 transport (docs/design/sessions.md section 3.3): one request
//! per connection, read under a deadline, with the body read only after the caller admits the
//! request from its headers. A rejected or oversized body is never buffered: the connection is
//! answered and closed after a short, bounded drain.

use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    str::FromStr,
    time::{Duration, Instant},
};

use tiny_http::Method;

/// Longest request line plus headers accepted.
const MAX_HEAD: usize = 16 * 1024;
/// How long a rejection keeps reading what the client already sent, so the close does not
/// reset the connection before the client reads the answer.
const LINGER: Duration = Duration::from_secs(1);
const LINGER_BYTES: usize = 256 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// One parsed request head, holding the connection it arrived on.
pub struct Request {
    stream: TcpStream,
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    content_length: Option<u64>,
    expects_continue: bool,
    /// Bytes read past the head, the start of the body.
    early: Vec<u8>,
}

/// Why a head could not be read; each maps to the status the connection is answered with,
/// or none when the client never finished sending it.
#[derive(Debug, PartialEq, Eq)]
pub enum HeadError {
    /// Closed or timed out before the head ended; nothing is answered.
    Incomplete,
    Malformed,
    TooLarge,
    /// A `Transfer-Encoding` body, which the receiver does not take.
    NeedsLength,
}

impl HeadError {
    pub fn status(&self) -> Option<u16> {
        match self {
            HeadError::Incomplete => None,
            HeadError::Malformed => Some(400),
            HeadError::TooLarge => Some(431),
            HeadError::NeedsLength => Some(411),
        }
    }
}

/// Sets the read timeout to what is left before `deadline`, failing once it has passed.
fn arm(stream: &TcpStream, deadline: Instant) -> io::Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    stream.set_read_timeout(Some(left))
}

/// Reads and parses a request head, giving up at `deadline`.
pub fn read_head(stream: TcpStream, deadline: Instant) -> Result<Request, (TcpStream, HeadError)> {
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err((stream, HeadError::TooLarge));
        }
        if arm(&stream, deadline).is_err() {
            return Err((stream, HeadError::Incomplete));
        }
        match (&stream).read(&mut chunk) {
            Ok(0) | Err(_) => return Err((stream, HeadError::Incomplete)),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    if end > MAX_HEAD {
        return Err((stream, HeadError::TooLarge));
    }
    let early = buf[end + 4..].to_vec();
    match parse_head(&buf[..end]) {
        Ok(head) => Ok(Request {
            stream,
            method: head.method,
            url: head.url,
            headers: head.headers,
            content_length: head.content_length,
            expects_continue: head.expects_continue,
            early,
        }),
        Err(e) => Err((stream, e)),
    }
}

#[derive(Debug)]
struct Head {
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    content_length: Option<u64>,
    expects_continue: bool,
}

fn parse_head(raw: &[u8]) -> Result<Head, HeadError> {
    let text = std::str::from_utf8(raw).map_err(|_| HeadError::Malformed)?;
    let mut lines = text.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(url), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(HeadError::Malformed);
    };
    if method.is_empty() || url.is_empty() || !version.starts_with("HTTP/1.") {
        return Err(HeadError::Malformed);
    }
    let method = Method::from_str(method).map_err(|_| HeadError::Malformed)?;
    let mut headers = Vec::new();
    for line in lines {
        // Folded continuation lines are obsolete, and a request smuggling vector.
        if line.starts_with([' ', '\t']) {
            return Err(HeadError::Malformed);
        }
        let (name, value) = line.split_once(':').ok_or(HeadError::Malformed)?;
        if name.is_empty() || name.ends_with([' ', '\t']) {
            return Err(HeadError::Malformed);
        }
        headers.push((name.to_owned(), value.trim().to_owned()));
    }
    if headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("Transfer-Encoding")) {
        return Err(HeadError::NeedsLength);
    }
    let mut content_length = None;
    for (_, value) in headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("Content-Length")) {
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Err(HeadError::Malformed);
        }
        // A length too long for u64 is still a length, and far over any cap.
        let n = value.parse::<u64>().unwrap_or(u64::MAX);
        if content_length.is_some_and(|c| c != n) {
            return Err(HeadError::Malformed);
        }
        content_length = Some(n);
    }
    let expects_continue = headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("Expect") && v.eq_ignore_ascii_case("100-continue"));
    Ok(Head { method, url: url.to_owned(), headers, content_length, expects_continue })
}

impl Request {
    pub fn method(&self) -> &Method {
        &self.method
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The declared body length; absent means no body.
    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    /// Reads the declared body, which the caller has already held to its cap. A short or late
    /// body is an error.
    pub fn read_body(&mut self, deadline: Instant) -> io::Result<Vec<u8>> {
        let len = usize::try_from(self.content_length.unwrap_or(0))
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let mut body = std::mem::take(&mut self.early);
        body.truncate(len);
        if body.len() < len && self.expects_continue {
            self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        let mut chunk = [0u8; 8192];
        while body.len() < len {
            arm(&self.stream, deadline)?;
            let want = (len - body.len()).min(chunk.len());
            match (&self.stream).read(&mut chunk[..want])? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => body.extend_from_slice(&chunk[..n]),
            }
        }
        Ok(body)
    }

    /// Answers and closes the connection.
    pub fn respond(self, code: u16, content_type: Option<&str>, body: &[u8]) {
        let _ = write_response(&self.stream, code, content_type, body);
        let _ = self.stream.shutdown(Shutdown::Write);
    }

    /// Answers a request whose body was not read, then reads and discards what the client
    /// already sent, within a small time and byte budget, before closing.
    pub fn reject(self, code: u16, content_type: Option<&str>, body: &[u8]) {
        let stream = self.stream;
        let _ = write_response(&stream, code, content_type, body);
        linger(stream);
    }
}

/// Answers a connection whose head could not be parsed, then closes it as `reject` does.
pub fn reject_stream(stream: TcpStream, code: u16) {
    let _ = write_response(&stream, code, None, b"");
    linger(stream);
}

/// Turns a connection away without reading it, for when every reading slot is taken.
pub fn refuse_busy(stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    let _ = write_response(&stream, 503, None, b"");
    let _ = stream.shutdown(Shutdown::Both);
}

fn linger(stream: TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let deadline = Instant::now() + LINGER;
    let mut chunk = [0u8; 8192];
    let mut left = LINGER_BYTES;
    while left > 0 && arm(&stream, deadline).is_ok() {
        match (&stream).read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => left = left.saturating_sub(n),
        }
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        100 => "Continue",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn write_response(mut stream: &TcpStream, code: u16, content_type: Option<&str>, body: &[u8]) -> io::Result<()> {
    let mut out = format!("HTTP/1.1 {code} {}\r\nConnection: close\r\n", reason(code));
    if let Some(ct) = content_type {
        out.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    // A 204 carries no body and, per RFC 9110, no Content-Length.
    if code != 204 {
        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    if code != 204 {
        bytes.extend_from_slice(body);
    }
    stream.write_all(&bytes)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_head() {
        let head = parse_head(b"POST /hook?x=1 HTTP/1.1\r\nHost: a\r\nX-Bashboard-Token: t \r\nContent-Length: 12").unwrap();
        assert_eq!(head.method, Method::Post);
        assert_eq!(head.url, "/hook?x=1");
        assert_eq!(head.content_length, Some(12));
        assert!(head.headers.contains(&("X-Bashboard-Token".into(), "t".into())));
        assert!(!head.expects_continue);
    }

    #[test]
    fn content_length_rules() {
        let len = |h: &str| parse_head(format!("POST / HTTP/1.1\r\n{h}").as_bytes()).map(|h| h.content_length);
        assert_eq!(len("Host: a"), Ok(None));
        assert_eq!(len("content-length: 17592186044416"), Ok(Some(17_592_186_044_416)));
        assert_eq!(len("Content-Length: 99999999999999999999999"), Ok(Some(u64::MAX)));
        assert_eq!(len("Content-Length: -1"), Err(HeadError::Malformed));
        assert_eq!(len("Content-Length: 1, 2"), Err(HeadError::Malformed));
        assert_eq!(len("Content-Length: 3\r\nContent-Length: 4"), Err(HeadError::Malformed));
        assert_eq!(len("Content-Length: 3\r\nContent-Length: 3"), Ok(Some(3)));
        assert_eq!(len("Transfer-Encoding: chunked"), Err(HeadError::NeedsLength));
    }

    #[test]
    fn malformed_heads() {
        let bad = |raw: &str| parse_head(raw.as_bytes()).unwrap_err();
        assert_eq!(bad("POST /"), HeadError::Malformed);
        assert_eq!(bad("POST / SPDY/3"), HeadError::Malformed);
        assert_eq!(bad("POST / HTTP/1.1\r\nNoColon"), HeadError::Malformed);
        assert_eq!(bad("POST / HTTP/1.1\r\nA: b\r\n folded"), HeadError::Malformed);
        assert_eq!(bad("POST / HTTP/1.1\r\nName : v"), HeadError::Malformed);
    }
}

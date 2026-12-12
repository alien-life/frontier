//! HTTP/1.1 as the console uses it before BAP: the sign-on POST, the Demonware auth POST and the content-manifest GET
//! (sre_server/server.py `_http_loop`, `_http_response`; the rules `signon`, `content-manifest`, `demonware-auth` of
//! destiny_re/server/rules.json, which XeniaDestiny's rules_patch_x360.json points at the `_x360` overlays).
//!
//! [`HttpConn`] is the sans-IO connection: bytes in -> requests (and the `100 Continue` the Python sends), a response in ->
//! bytes out and whether to close. The services are request -> response functions in [`signon`], [`auth`], [`manifest`];
//! [`route`] picks one the way the rule table does (first match in rule order).

pub mod auth;
pub mod manifest;
pub mod signon;

use thiserror::Error;

use crate::sniff::HTTP_METHODS;

/// server.py: the request head may not exceed this before its blank line (`read_until(b"\r\n\r\n", 262144, ...)`).
pub const MAX_HEAD: usize = 262_144;
/// A chunk-size line longer than this is refused (`read_until(b"\r\n", 4096, ...)`).
pub const MAX_CHUNK_LINE: usize = 4096;
/// The largest request body accepted (Content-Length, or the total of a chunked body), R1-1. The Python had no limit
/// (`read_exact(int(content-length))`); the game's requests are tiny (prod corpus: Demonware auth 103 bytes, sign-on 102,
/// manifest GET 0), so 64 KiB is ~600x headroom. Over it the connection gets `HttpError::BodyTooLarge` and is closed.
pub const MAX_BODY: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    /// the request target as sent (path and query)
    pub target: String,
    pub version: String,
    pub path: String,
    pub query: String,
    /// header lines as sent ([name, value], value stripped), the log's `headers`
    pub header_list: Vec<(String, String)>,
    /// lower-case name -> value; repeated headers joined with ", " (server.py)
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// the head as received (request line, headers, blank line), for the log's `data`
    pub head: Vec<u8>,
}

impl HttpRequest {
    /// A header by lower-case name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The Host header without its port (server.py `host_hdr`); "" when absent.
    pub fn host(&self) -> &str {
        match self.header("host") {
            Some(h) if !h.is_empty() => h.rsplit_once(':').map(|(a, _)| a).unwrap_or(h),
            _ => "",
        }
    }

    /// The client asked to close after the response: `Connection: close`, or HTTP/1.0 without keep-alive.
    pub fn client_close(&self) -> bool {
        let conn = self.header("connection").unwrap_or("").to_ascii_lowercase();
        conn == "close" || (self.version == "HTTP/1.0" && conn != "keep-alive")
    }

    /// The query string's parameters in order (handlers/signon.py `params`: split on & and the first =, no decoding).
    pub fn params(&self) -> Vec<(String, String)> {
        self.query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| match p.split_once('=') {
                Some((k, v)) => (k.to_string(), v.to_string()),
                None => (p.to_string(), String::new()),
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HttpError {
    #[error("header too large")]
    HeadTooLarge,
    #[error("bad chunk size line")]
    BadChunk,
    /// a Content-Length or a chunked total above the connection's body limit ([`MAX_BODY`] by default)
    #[error("body too large")]
    BodyTooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpEvent {
    /// write these bytes now (the `HTTP/1.1 100 Continue` for `Expect: 100-continue`)
    Send(Vec<u8>),
    Request(HttpRequest),
    /// the next bytes are not an HTTP request: the stream goes on as raw bytes, starting with these (server.py hands the
    /// connection to the raw loop)
    NotHttp(Vec<u8>),
    /// the connection is broken: close it (the Python's "internal error")
    Error(HttpError),
}

enum State {
    Head,
    Body { req: HttpRequest, remaining: usize },
    ChunkSize { req: HttpRequest },
    ChunkData { req: HttpRequest, remaining: usize },
    Trailer { req: HttpRequest },
    Done,
}

/// One HTTP connection, sans-IO (server.py `_http_loop` without the sockets): keep-alive, `Expect: 100-continue`,
/// Content-Length and chunked bodies.
pub struct HttpConn {
    buf: Vec<u8>,
    state: State,
    max_body: usize,
}

impl Default for HttpConn {
    fn default() -> Self {
        Self::new()
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

impl HttpConn {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            state: State::Head,
            max_body: MAX_BODY,
        }
    }

    /// A connection with another body limit (bytes; Content-Length or chunked total).
    pub fn with_max_body(max_body: usize) -> Self {
        Self {
            max_body,
            ..Self::new()
        }
    }

    /// Feeds received bytes; returns what happened, in order. After `NotHttp` or `Error` nothing more is parsed.
    pub fn feed(&mut self, data: &[u8]) -> Vec<HttpEvent> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            match std::mem::replace(&mut self.state, State::Done) {
                State::Done => return out,
                State::Head => {
                    if self.buf.is_empty() {
                        self.state = State::Head;
                        return out;
                    }
                    let first8 = &self.buf[..self.buf.len().min(8)];
                    if !HTTP_METHODS.iter().any(|m| first8.starts_with(m)) {
                        if HTTP_METHODS
                            .iter()
                            .any(|m| m.len() > first8.len() && m.starts_with(first8))
                        {
                            self.state = State::Head;
                            return out;
                        }
                        out.push(HttpEvent::NotHttp(std::mem::take(&mut self.buf)));
                        return out;
                    }
                    let Some(end) = find(&self.buf, b"\r\n\r\n") else {
                        if self.buf.len() > MAX_HEAD {
                            out.push(HttpEvent::Error(HttpError::HeadTooLarge));
                            return out;
                        }
                        self.state = State::Head;
                        return out;
                    };
                    let head: Vec<u8> = self.buf.drain(..end + 4).collect();
                    let req = parse_head(head);
                    if req
                        .header("expect")
                        .is_some_and(|e| e.eq_ignore_ascii_case("100-continue"))
                    {
                        out.push(HttpEvent::Send(b"HTTP/1.1 100 Continue\r\n\r\n".to_vec()));
                    }
                    if req
                        .header("transfer-encoding")
                        .is_some_and(|t| t.to_ascii_lowercase().contains("chunked"))
                    {
                        self.state = State::ChunkSize { req };
                    } else if let Some(n) = req
                        .header("content-length")
                        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                    {
                        match n.parse::<usize>() {
                            Ok(n) if n > self.max_body => {
                                out.push(HttpEvent::Error(HttpError::BodyTooLarge));
                                return out;
                            }
                            Ok(n) => self.state = State::Body { req, remaining: n },
                            Err(_) => {
                                out.push(HttpEvent::Error(HttpError::HeadTooLarge));
                                return out;
                            }
                        }
                    } else {
                        out.push(HttpEvent::Request(req));
                        self.state = State::Head;
                    }
                }
                State::Body { mut req, remaining } => {
                    if self.buf.len() < remaining {
                        self.state = State::Body { req, remaining };
                        return out;
                    }
                    req.body = self.buf.drain(..remaining).collect();
                    out.push(HttpEvent::Request(req));
                    self.state = State::Head;
                }
                State::ChunkSize { req } => {
                    let Some(nl) = find(&self.buf, b"\r\n") else {
                        if self.buf.len() > MAX_CHUNK_LINE {
                            out.push(HttpEvent::Error(HttpError::BadChunk));
                            return out;
                        }
                        self.state = State::ChunkSize { req };
                        return out;
                    };
                    let line: Vec<u8> = self.buf.drain(..nl + 2).collect();
                    let text = latin1(&line[..nl]);
                    let size_text = text.split(';').next().unwrap_or("").trim();
                    let size = if size_text.is_empty() {
                        Ok(0)
                    } else {
                        usize::from_str_radix(size_text, 16)
                    };
                    match size {
                        Ok(0) => self.state = State::Trailer { req },
                        Ok(n) if n > self.max_body.saturating_sub(req.body.len()) => {
                            out.push(HttpEvent::Error(HttpError::BodyTooLarge));
                            return out;
                        }
                        Ok(n) => self.state = State::ChunkData { req, remaining: n },
                        Err(_) => {
                            out.push(HttpEvent::Error(HttpError::BadChunk));
                            return out;
                        }
                    }
                }
                State::ChunkData { mut req, remaining } => {
                    if self.buf.len() < remaining + 2 {
                        self.state = State::ChunkData { req, remaining };
                        return out;
                    }
                    req.body.extend(self.buf.drain(..remaining));
                    self.buf.drain(..2);
                    self.state = State::ChunkSize { req };
                }
                State::Trailer { req } => {
                    // server.py reads ONE more line (the trailer terminator)
                    let Some(nl) = find(&self.buf, b"\r\n") else {
                        if self.buf.len() > 65_536 {
                            out.push(HttpEvent::Error(HttpError::BadChunk));
                            return out;
                        }
                        self.state = State::Trailer { req };
                        return out;
                    };
                    self.buf.drain(..nl + 2);
                    out.push(HttpEvent::Request(req));
                    self.state = State::Head;
                }
            }
        }
    }

    /// The bytes of a response to `req` and whether to close after them (the response's own `close` or the client's).
    pub fn respond(&self, req: &HttpRequest, resp: &HttpResponse, date: &str) -> (Vec<u8>, bool) {
        let close = resp.close || req.client_close();
        (resp.to_bytes(&req.method, close, date), close)
    }
}

fn parse_head(head: Vec<u8>) -> HttpRequest {
    let text = latin1(&head[..head.len() - 4]);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let parts: Vec<&str> = first.split(' ').collect();
    let method = parts[0].to_string();
    let target = parts.get(1).copied().unwrap_or("").to_string();
    let version = parts.get(2).copied().unwrap_or("HTTP/1.0").to_string();
    let mut header_list = Vec::new();
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.trim().to_string();
        header_list.push((name.to_string(), value.clone()));
        let key = name.trim().to_lowercase();
        if let Some(e) = headers.iter_mut().find(|(k, _)| *k == key) {
            e.1 = format!("{}, {}", e.1, value);
        } else {
            headers.push((key, value));
        }
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.clone(), String::new()),
    };
    HttpRequest {
        method,
        target,
        version,
        path,
        query,
        header_list,
        headers,
        body: Vec::new(),
        head,
    }
}

/// A response (the Python's response spec as the handlers return it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    /// `None` = the standard phrase (http.client.responses, "OK" when unknown)
    pub reason: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// close the connection after this response
    pub close: bool,
    /// do not add a Content-Length header
    pub no_content_length: bool,
}

impl HttpResponse {
    pub fn new(status: u16, content_type: &str, body: Vec<u8>, close: bool) -> Self {
        Self {
            status,
            reason: None,
            headers: vec![("Content-Type".into(), content_type.into())],
            body,
            close,
            no_content_length: false,
        }
    }

    /// The rule table's default for HTTP (rules.json `defaults.http`): 404, text/plain, empty body.
    pub fn not_found() -> Self {
        Self::new(404, "text/plain", Vec::new(), false)
    }

    /// server.py `_http_response`: the status line, the given headers, then Content-Length, Date and Connection unless given;
    /// no body for HEAD. `date` = an HTTP date ([`http_date`]).
    pub fn to_bytes(&self, method: &str, close: bool, date: &str) -> Vec<u8> {
        let mut headers = self.headers.clone();
        let have =
            |hs: &Vec<(String, String)>, n: &str| hs.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
        if !have(&headers, "content-length") && !self.no_content_length {
            headers.push(("Content-Length".into(), self.body.len().to_string()));
        }
        if !have(&headers, "date") {
            headers.push(("Date".into(), date.into()));
        }
        if !have(&headers, "connection") {
            headers.push((
                "Connection".into(),
                if close { "close" } else { "keep-alive" }.into(),
            ));
        }
        let reason = self
            .reason
            .clone()
            .unwrap_or_else(|| reason_phrase(self.status).to_string());
        let mut head = format!("HTTP/1.1 {} {}\r\n", self.status, reason);
        for (k, v) in &headers {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        // latin-1, as the Python encodes the head
        let mut out: Vec<u8> = head
            .chars()
            .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
            .collect();
        if method != "HEAD" {
            out.extend_from_slice(&self.body);
        }
        out
    }

    /// The headers the Python logs with the response (`http_response` line): the given ones plus the added ones.
    pub fn logged_headers(&self, close: bool, date: &str) -> Vec<(String, String)> {
        let bytes = self.to_bytes("HEAD", close, date);
        let text = latin1(&bytes);
        text.split("\r\n")
            .skip(1)
            .filter(|l| !l.is_empty())
            .filter_map(|l| l.split_once(": "))
            .map(|(k, v)| (k.into(), v.into()))
            .collect()
    }
}

/// http.client.responses for the statuses a handler can produce ("OK" for an unknown one, as server.py).
pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Request Entity Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "OK",
    }
}

/// `email.utils.formatdate(t, usegmt=True)`: "Tue, 27 Oct 2026 18:00:00 GMT".
pub fn http_date(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs = unix_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    const WD: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MO: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        WD[days.rem_euclid(7) as usize],
        d,
        MO[(m - 1) as usize],
        y,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Days since 1970-01-01 -> (year, month, day) (H. Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Which service answers a request: the rule table's HTTP rules in their order (rules.json: `signon` = target matches
/// `(?i)/SignOn`; `content-manifest` = GET and path `/content_manifest/*`; `demonware-auth` = target matches `(?i)/auth/`),
/// else the default 404.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    SignOn,
    ContentManifest,
    DemonwareAuth,
    NotFound,
}

pub fn route(req: &HttpRequest) -> Service {
    let target = if req.target.is_empty() {
        &req.path
    } else {
        &req.target
    };
    let lower = target.to_ascii_lowercase();
    if lower.contains("/signon") {
        Service::SignOn
    } else if req.method.eq_ignore_ascii_case("GET") && req.path.starts_with("/content_manifest/") {
        Service::ContentManifest
    } else if lower.contains("/auth/") {
        Service::DemonwareAuth
    } else {
        Service::NotFound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(data: &[u8]) -> HttpRequest {
        let mut c = HttpConn::new();
        match c.feed(data).pop() {
            Some(HttpEvent::Request(r)) => r,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn requests() {
        let r = one(b"POST /SignOn?platform=xenon&build=41375.14 HTTP/1.1\r\nHost: www6.signon.gravityshavings.net\r\nContent-Length: 3\r\n\r\nabc");
        assert_eq!(
            (
                r.method.as_str(),
                r.path.as_str(),
                r.query.as_str(),
                r.body.as_slice()
            ),
            (
                "POST",
                "/SignOn",
                "platform=xenon&build=41375.14",
                b"abc".as_slice()
            )
        );
        assert_eq!(r.host(), "www6.signon.gravityshavings.net");
        assert_eq!(
            r.params(),
            vec![
                ("platform".into(), "xenon".into()),
                ("build".into(), "41375.14".into())
            ]
        );
        assert_eq!(route(&r), Service::SignOn);
        assert!(!r.client_close());
        let r = one(b"GET /content_manifest/manifest_en.pb HTTP/1.1\r\nHost: a:80\r\nX-A: 1\r\nx-a: 2\r\n\r\n");
        assert_eq!(r.header("x-a"), Some("1, 2"));
        assert_eq!(r.host(), "a");
        assert_eq!(route(&r), Service::ContentManifest);
        let r = one(b"POST /auth/ HTTP/1.0\r\n\r\n");
        assert_eq!(route(&r), Service::DemonwareAuth);
        assert!(r.client_close());
        assert_eq!(
            route(&one(b"GET /other HTTP/1.1\r\n\r\n")),
            Service::NotFound
        );
    }

    #[test]
    fn keepalive_continue_chunked() {
        let mut c = HttpConn::new();
        let ev = c.feed(
            b"POST /x HTTP/1.1\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        assert_eq!(
            ev,
            vec![HttpEvent::Send(b"HTTP/1.1 100 Continue\r\n\r\n".to_vec())]
        );
        let ev = c.feed(b"3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\nGET /a HTTP/1.1\r\n\r\nGE");
        assert_eq!(ev.len(), 2);
        let HttpEvent::Request(r) = &ev[0] else {
            panic!()
        };
        assert_eq!(r.body, b"abcde");
        let ev = c.feed(b"T /b HTTP/1.1\r\n\r\n\x01\x02");
        assert!(
            matches!(&ev[..], [HttpEvent::Request(_), HttpEvent::NotHttp(rest)] if rest == b"\x01\x02")
        );
        let mut c = HttpConn::new();
        assert_eq!(
            c.feed(b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"),
            vec![HttpEvent::Error(HttpError::BadChunk)]
        );
        let mut c = HttpConn::new();
        let big = [b"GET /".as_slice(), &vec![b'a'; MAX_HEAD]].concat();
        assert_eq!(
            c.feed(&big),
            vec![HttpEvent::Error(HttpError::HeadTooLarge)]
        );
    }

    /// R1-1: a Content-Length or a chunked total above the limit closes at once (before the body is buffered); the limit
    /// itself is accepted.
    #[test]
    fn body_limit() {
        let mut c = HttpConn::new();
        let ev = c.feed(b"POST /SignOn HTTP/1.1\r\nContent-Length: 99999999999\r\n\r\nabc");
        assert_eq!(ev, vec![HttpEvent::Error(HttpError::BodyTooLarge)]);
        let mut c = HttpConn::new();
        let head = format!(
            "POST /SignOn HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY + 1
        );
        assert_eq!(
            c.feed(head.as_bytes()),
            vec![HttpEvent::Error(HttpError::BodyTooLarge)]
        );
        let mut c = HttpConn::new();
        let head = format!("POST /SignOn HTTP/1.1\r\nContent-Length: {MAX_BODY}\r\n\r\n");
        let mut data = head.into_bytes();
        data.extend(vec![b'x'; MAX_BODY]);
        assert!(matches!(&c.feed(&data)[..], [HttpEvent::Request(r)] if r.body.len() == MAX_BODY));
        // chunked: many small chunks whose total passes the limit
        let mut c = HttpConn::with_max_body(10);
        let ev = c.feed(
            b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nabcdef\r\n4\r\nghij\r\n",
        );
        assert!(ev.is_empty(), "{ev:?}");
        assert_eq!(
            c.feed(b"1\r\nk\r\n"),
            vec![HttpEvent::Error(HttpError::BodyTooLarge)]
        );
        let mut c = HttpConn::with_max_body(10);
        assert!(matches!(
            &c.feed(b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nabcdef\r\n4\r\nghij\r\n0\r\n\r\n")[..],
            [HttpEvent::Request(r)] if r.body == b"abcdefghij"
        ));
        // one huge chunk size
        let mut c = HttpConn::new();
        assert_eq!(
            c.feed(b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nfffffffff\r\n"),
            vec![HttpEvent::Error(HttpError::BodyTooLarge)]
        );
    }

    #[test]
    fn response_bytes() {
        let r = HttpResponse::new(200, "application/json", b"{}".to_vec(), true);
        let date = http_date(1_793_064_097);
        assert_eq!(date, "Tue, 27 Oct 2026 01:21:37 GMT"); // the prod http_response line of ts 1793064097
        assert_eq!(
            r.to_bytes("POST", true, &date),
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nDate: {date}\r\nConnection: close\r\n\r\n{{}}").into_bytes()
        );
        assert!(HttpResponse::not_found()
            .to_bytes("HEAD", false, &date)
            .ends_with(b"keep-alive\r\n\r\n"));
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT");
    }
}

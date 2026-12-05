//! The little HTTP/1.1 the fake needs: one request per connection, `Content-Length` or chunked
//! request bodies, and `connection: close` responses (an SSE body ends when the socket closes).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// The most request-head bytes accepted.
const MAX_HEAD_BYTES: usize = 64 * 1024;

/// One parsed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub method: String,
    pub url: String,
    /// Lower-cased names in arrival order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn read_line(reader: &mut impl BufRead, budget: &mut usize) -> io::Result<String> {
    let mut line = Vec::new();
    let read = reader.by_ref().take(*budget as u64 + 1).read_until(b'\n', &mut line)?;
    if read > *budget {
        return Err(invalid("request head too large"));
    }
    *budget -= read;
    if !line.ends_with(b"\n") {
        return Err(invalid("truncated request head"));
    }
    line.pop();
    if line.ends_with(b"\r") {
        line.pop();
    }
    String::from_utf8(line).map_err(|_| invalid("request head is not UTF-8"))
}

/// Read one request, refusing bodies over `max_body` bytes with the TS fixture's message.
pub(crate) fn read_request(stream: &TcpStream, max_body: usize) -> io::Result<Request> {
    let mut reader = BufReader::new(stream);
    let mut budget = MAX_HEAD_BYTES;
    let request_line = read_line(&mut reader, &mut budget)?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(url)) = (parts.next(), parts.next()) else {
        return Err(invalid("malformed request line"));
    };
    let (method, url) = (method.to_owned(), url.to_owned());
    let mut headers = Vec::new();
    loop {
        let line = read_line(&mut reader, &mut budget)?;
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(invalid("malformed header"));
        };
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    let header = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let too_large = || invalid(format!("E2E model request exceeded {max_body} bytes."));
    let mut body = Vec::new();
    if header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        let mut line_budget = MAX_HEAD_BYTES;
        loop {
            let size_line = read_line(&mut reader, &mut line_budget)?;
            let size_text = size_line.split(';').next().unwrap_or_default().trim();
            let size = usize::from_str_radix(size_text, 16).map_err(|_| invalid("malformed chunk size"))?;
            if size == 0 {
                // Trailers, then the blank line.
                while !read_line(&mut reader, &mut line_budget)?.is_empty() {}
                break;
            }
            if body.len() + size > max_body {
                return Err(too_large());
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf)?;
        }
    } else if let Some(length) = header("content-length") {
        let length: usize = length.parse().map_err(|_| invalid("malformed content-length"))?;
        if length > max_body {
            return Err(too_large());
        }
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    }
    Ok(Request { method, url, headers, body })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

/// Write a status line and headers; the body follows and ends when the connection closes.
pub(crate) fn write_head(stream: &mut impl Write, status: u16, headers: &[(String, String)]) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

/// Write a whole response with a `content-length`.
pub(crate) fn write_response(
    stream: &mut impl Write,
    status: u16,
    headers: &[(String, String)],
    body: &[u8],
) -> io::Result<()> {
    let mut all = headers.to_vec();
    all.push(("content-length".to_owned(), body.len().to_string()));
    write_head(stream, status, &all)?;
    stream.write_all(body)?;
    stream.flush()
}

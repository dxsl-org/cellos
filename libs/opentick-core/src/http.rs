// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Strict `#![no_std]` HTTP/1.1 request parser, query decoder, and response/SSE builders.

use alloc::{format, string::String, vec::Vec};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub host: String,
    pub origin: String,
    pub fetch_site: String,
    pub opentick_header: bool,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseOutcome {
    /// Need more bytes from the socket before `\r\n\r\n`.
    Incomplete,
    /// Complete valid request head (`consumed_bytes` includes `\r\n\r\n`).
    Request { req: HttpRequest, consumed: usize },
    /// Malformed or forbidden request framing: reply with `(status_line, json_error_msg)` and close.
    Reject(&'static str, &'static str),
}

pub const MAX_HEADER_BYTES: usize = 16_384;
pub const MAX_INPUT_VALUE: f64 = 1_000_000_000.0;

pub fn find_header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Parses a buffered HTTP/1.x request head non-blockingly (suitable for both Cellos async IPC reactor and std).
pub fn parse_http_request(data: &[u8]) -> ParseOutcome {
    let Some(end) = find_header_end(data) else {
        if data.len() >= MAX_HEADER_BYTES {
            return ParseOutcome::Reject(
                "431 Request Header Fields Too Large",
                "Request headers are too large",
            );
        }
        return ParseOutcome::Incomplete;
    };
    if end > MAX_HEADER_BYTES {
        return ParseOutcome::Reject(
            "431 Request Header Fields Too Large",
            "Request headers are too large",
        );
    }

    let head = String::from_utf8_lossy(&data[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let Some(first_line) = lines.next() else {
        return ParseOutcome::Reject("400 Bad Request", "Missing request line");
    };
    let mut tokens = first_line.split_whitespace();
    let Some(method) = tokens.next() else {
        return ParseOutcome::Reject("400 Bad Request", "Missing method");
    };
    let Some(target) = tokens.next() else {
        return ParseOutcome::Reject("400 Bad Request", "Missing request target");
    };
    match tokens.next() {
        Some(v) if v == "HTTP/1.1" || v == "HTTP/1.0" => {}
        _ => {
            return ParseOutcome::Reject(
                "505 HTTP Version Not Supported",
                "Only HTTP/1.0 and HTTP/1.1 are supported",
            );
        }
    }
    if tokens.next().is_some() || !target.starts_with('/') {
        return ParseOutcome::Reject("400 Bad Request", "Malformed request line");
    }

    let mut host = String::new();
    let mut origin = String::new();
    let mut fetch_site = String::new();
    let mut opentick_header = false;
    let mut token = String::new();

    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return ParseOutcome::Reject("400 Bad Request", "Malformed header line");
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            if value != "0" {
                return ParseOutcome::Reject(
                    "413 Payload Too Large",
                    "Request bodies are not supported; send parameters in the query string",
                );
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return ParseOutcome::Reject(
                "501 Not Implemented",
                "Transfer-Encoding is not supported; send parameters in the query string",
            );
        } else if name.eq_ignore_ascii_case("host") {
            host = value.to_ascii_lowercase();
        } else if name.eq_ignore_ascii_case("origin") {
            origin = value.to_ascii_lowercase();
        } else if name.eq_ignore_ascii_case("sec-fetch-site") {
            fetch_site = value.to_ascii_lowercase();
        } else if name.eq_ignore_ascii_case("x-opentick-token") {
            token = String::from(value);
        } else if name.eq_ignore_ascii_case("x-opentick") {
            opentick_header = true;
        }
    }

    let mut pq = target.splitn(2, '?');
    let path = String::from(pq.next().unwrap_or("/"));
    let query = String::from(pq.next().unwrap_or(""));

    ParseOutcome::Request {
        req: HttpRequest {
            method: String::from(method),
            path,
            query,
            host,
            origin,
            fetch_site,
            opentick_header,
            token,
        },
        consumed: end + 4,
    }
}

#[inline]
fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'+' {
            out.push(b' ');
            i += 1;
        } else if c == b'%' && i + 2 < bytes.len() {
            match (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 3;
                }
                _ => {
                    out.push(c);
                    i += 1;
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut kv = pair.splitn(2, '=');
        if let (Some(k), Some(v)) = (kv.next(), kv.next()) {
            if k == key {
                return Some(percent_decode(v));
            }
        }
    }
    None
}

pub fn opt_u64(query: &str, key: &str) -> Result<Option<u64>, String> {
    match query_param(query, key) {
        None => Ok(None),
        Some(v) => v
            .trim()
            .parse::<u64>()
            .map(Some)
            .map_err(|_| format!("Parameter '{key}' must be a whole number")),
    }
}

pub fn param_u64(query: &str, key: &str, default: u64) -> Result<u64, String> {
    Ok(opt_u64(query, key)?.unwrap_or(default))
}

pub fn opt_amount(query: &str, key: &str) -> Result<Option<f64>, String> {
    match query_param(query, key) {
        None => Ok(None),
        Some(v) => match v.trim().parse::<f64>() {
            Ok(n) => {
                if !n.is_finite() || n < 0.0 || n > MAX_INPUT_VALUE {
                    Err(format!(
                        "Parameter '{key}' must be a number from 0 to 1000000000"
                    ))
                } else {
                    Ok(Some(n))
                }
            }
            Err(_) => Err(format!("Parameter '{key}' must be a number")),
        },
    }
}

pub fn amount_or_zero(query: &str, key: &str) -> Result<f64, String> {
    Ok(opt_amount(query, key)?.unwrap_or(0.0))
}

pub fn format_http_header(status: &str, content_type: &str, content_len: usize) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {content_len}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n"
    )
}

pub fn format_error_json(message: &str) -> String {
    format!(
        "{{\"ok\":false,\"error\":\"{}\"}}",
        crate::json::escape(message)
    )
}

pub const SSE_STREAM_HEADER: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: keep-alive\r\n\r\n";

pub fn format_sse_event(data: &str) -> String {
    format!("data: {data}\n\n")
}

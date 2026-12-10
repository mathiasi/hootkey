// SPDX-License-Identifier: GPL-3.0-or-later
//! A local page for Chrome that calls getUserMedia on the C920, counts its
//! frames and reports numbers back here: `webcam serve`. It listens on
//! 127.0.0.1 only. The page shows no video: frames are counted and closed.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::{Value, json};

use crate::stats::Out;

const PAGE: &str = include_str!("page.html");

fn handle(stream: TcpStream, out: &Out) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut r = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    r.read_line(&mut first)?;
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut w = stream;
    let parts: Vec<&str> = first.split_whitespace().collect();
    let (method, path) = (
        parts.first().copied().unwrap_or(""),
        parts.get(1).copied().unwrap_or(""),
    );
    if method == "GET" && (path == "/" || path.starts_with("/?")) {
        write!(
            w,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
            PAGE.len()
        )?;
    } else if method == "POST" && path == "/report" && len <= 65536 {
        let mut body = vec![0u8; len];
        r.read_exact(&mut body)?;
        if let Ok(v) = serde_json::from_slice::<Value>(&body) {
            out.value(&json!({"event": "page", "at_us": crate::cycles::now_us(), "data": v}));
        }
        write!(w, "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
    } else {
        write!(
            w,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )?;
    }
    w.flush()
}

pub fn serve(port: u16, out: &Out) -> Result<(), String> {
    let l = TcpListener::bind(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    out.value(&json!({"event": "serving", "port": port}));
    for s in l.incoming().flatten() {
        let _ = handle(s, out);
    }
    Ok(())
}

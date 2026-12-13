//! Tiny HTTP server for the test pages. Chromium maps `*.test` to it
//! (--host-resolver-rules), and the Host header picks `test/<host>/`, so
//! one port can play first-party and third-party sites.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;

pub fn start(root: PathBuf) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    return;
                }
                let target = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut host = String::new();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("host:") {
                        host = v.trim().split(':').next().unwrap_or("").to_string();
                    }
                }
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let (status, ctype, body) = if path == "/echo" {
                    ("200 OK", "text/plain", query.as_bytes().to_vec())
                } else {
                    let rel = if path.ends_with('/') { format!("{path}index.html") } else { path.to_string() };
                    let file = root.join(&host).join(rel.trim_start_matches('/'));
                    match (file.starts_with(&root) && !rel.contains(".."), std::fs::read(&file)) {
                        (true, Ok(b)) => ("200 OK", content_type(&file), b),
                        _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
                    }
                };
                let mut out = &stream;
                let _ = write!(
                    out,
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
                     Access-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = out.write_all(&body);
            });
        }
    });
    port
}

fn content_type(p: &std::path::Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "application/javascript",
        Some("gif") => "image/gif",
        Some("css") => "text/css",
        _ => "application/octet-stream",
    }
}

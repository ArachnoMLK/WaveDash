//! Helpers shared by the tests.
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::path::PathBuf;

pub fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("wd-{}", crate::util::random_hex(8)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Small local HTTP server: the handler gets the path, the raw request head and the port, and returns status, headers, body.
/// A status of 0 means "never answer".
pub fn server(f: impl Fn(&str, &str, u16) -> (u16, String, Vec<u8>) + Send + Sync + 'static) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let f = std::sync::Arc::new(f);
    std::thread::spawn(move || for s in l.incoming() {
        let (Ok(mut s), f) = (s, f.clone()) else { continue };
        std::thread::spawn(move || {
            let (mut head, mut b) = (vec![], [0; 1024]);
            while !head.windows(4).any(|w| w == b"\r\n\r\n") { match s.read(&mut b) { Ok(n) if n > 0 => head.extend(&b[..n]), _ => return } }
            let head = String::from_utf8_lossy(&head).into_owned();
            let (status, headers, body) = f(head.split(' ').nth(1).unwrap_or("/"), &head, port);
            if status == 0 { std::thread::sleep(std::time::Duration::from_secs(60)) }
            let _ = write!(s, "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n", body.len());
            let _ = s.write_all(&body);
            let _ = s.shutdown(Shutdown::Write);
        });
    });
    port
}

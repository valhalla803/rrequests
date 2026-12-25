use std::io::Write as _;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

static SMALL_RESPONSE: OnceLock<Vec<u8>> = OnceLock::new();

fn small_response() -> &'static [u8] {
    SMALL_RESPONSE
        .get_or_init(|| {
            let mut items = String::from("{\"ok\":true,\"items\":[");
            for i in 0..50 {
                if i > 0 {
                    items.push(',');
                }
                items.push_str(&i.to_string());
            }
            items.push_str("]}");
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                items.len()
            );
            let mut resp = Vec::with_capacity(header.len() + items.len());
            resp.extend_from_slice(header.as_bytes());
            resp.extend_from_slice(items.as_bytes());
            resp
        })
        .as_slice()
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn trim_ascii(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if b == b' ' || b == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&b, rest)) = s.split_last() {
        if b == b' ' || b == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    s
}

async fn handle_connection(mut stream: TcpStream, small_resp: &'static [u8]) {
    let _ = stream.set_nodelay(true);
    let mut buf = Vec::with_capacity(64 * 1024);
    let mut resp_buf = Vec::with_capacity(64 * 1024);
    let mut tmp = [0u8; 16 * 1024];

    loop {
        let header_end = loop {
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
            match stream.read(&mut tmp).await {
                Ok(0) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(_) => return,
            }
        };

        let header_bytes = &buf[..header_end];
        let body_start = header_end + 4;

        let first_line_end = header_bytes
            .windows(2)
            .position(|w| w == b"\r\n")
            .unwrap_or(header_bytes.len());
        let request_line = &header_bytes[..first_line_end];
        let mut parts = request_line.split(|&b| b == b' ');
        let method = parts.next().unwrap_or(b"GET");
        let path = parts.next().unwrap_or(b"/");

        let mut content_length: usize = 0;
        let mut close_conn = false;
        for line in header_bytes[first_line_end..].split(|&b| b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(colon) = line.iter().position(|&b| b == b':') {
                let name = &line[..colon];
                let val = trim_ascii(&line[colon + 1..]);
                if name.eq_ignore_ascii_case(b"content-length") {
                    if let Ok(s) = std::str::from_utf8(val) {
                        content_length = s.trim().parse().unwrap_or(0);
                    }
                } else if name.eq_ignore_ascii_case(b"connection")
                    && val.eq_ignore_ascii_case(b"close")
                {
                    close_conn = true;
                }
            }
        }

        let is_post = method == b"POST";
        let is_slow = path == b"/slow";
        let total_req_len = body_start + content_length;

        while buf.len() < total_req_len {
            match stream.read(&mut tmp).await {
                Ok(0) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(_) => return,
            }
        }

        if is_post {
            let body = if content_length > 0 {
                &buf[body_start..total_req_len]
            } else {
                b"{}"
            };
            resp_buf.clear();
            let _ = write!(
                resp_buf,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                body.len()
            );
            resp_buf.extend_from_slice(body);
            if stream.write_all(&resp_buf).await.is_err() {
                return;
            }
        } else {
            if is_slow {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if stream.write_all(small_resp).await.is_err() {
                return;
            }
        }

        buf.drain(..total_req_len);
        if close_conn {
            return;
        }
    }
}

#[tokio::main]
async fn main() {
    let bind_addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:0".to_string());
    let listener = TcpListener::bind(&bind_addr)
        .await
        .expect("failed to bind benchmark server");
    let port = listener
        .local_addr()
        .expect("failed to read local address")
        .port();

    println!("PORT={port}");
    let _ = std::io::stdout().flush();

    let small_resp = small_response();

    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(handle_connection(stream, small_resp));
            }
            Err(_) => continue,
        }
    }
}

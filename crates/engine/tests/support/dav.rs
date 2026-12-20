//! A loopback server for one DAV request and its multi-status response.

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

pub async fn reply(server: &TcpListener, start: &str, requested: &str, xml: &str) {
    response(server, start, requested, "207 Multi-Status", xml).await;
}

pub async fn reject(server: &TcpListener, start: &str, requested: &str) {
    response(server, start, requested, "401 Unauthorized", "").await;
}

async fn response(server: &TcpListener, start: &str, requested: &str, status: &str, xml: &str) {
    let (stream, _) = server.accept().await.unwrap();
    let mut request = BufReader::new(stream);
    let mut line = String::new();
    request.read_line(&mut line).await.unwrap();
    assert!(line.starts_with(start));
    let mut length = 0;
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    request.read_exact(&mut body).await.unwrap();
    assert!(String::from_utf8(body).unwrap().contains(requested));

    let len = xml.len();
    let reply = format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{xml}");
    request.get_mut().write_all(reply.as_bytes()).await.unwrap();
}

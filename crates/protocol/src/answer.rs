//! Reading what a web server answers, up to a limit. Without one, a broken or
//! hostile calendar, contacts or Graph server could fill the memory: only the 30 s
//! time limit would stop it.

use reqwest::Response;

use crate::ProtocolError;

/// One answer of a calendar, contacts or Graph server (one page of a list).
pub const MAX_ANSWER: usize = 20 * 1024 * 1024;
/// The text of an error answer: only a few words of it are looked at.
pub const MAX_ERROR_TEXT: usize = 64 * 1024;

/// The whole answer as text, or an error when it is longer than `max` bytes.
pub(crate) async fn text_up_to(mut resp: Response, max: usize) -> Result<String, ProtocolError> {
    if resp.content_length().is_some_and(|n| n > max as u64) {
        return Err(too_big(max));
    }
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| ProtocolError::Http(e.without_url().to_string()))? {
        if data.len() + chunk.len() > max {
            return Err(too_big(max));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// The start of an error answer, enough to tell why. Never fails: what could not be
/// read is left out.
pub(crate) async fn error_text(mut resp: Response) -> String {
    let mut data = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let room = MAX_ERROR_TEXT - data.len();
        data.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if data.len() >= MAX_ERROR_TEXT {
            break;
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

/// Whether an answer was refused for being over `MAX_ANSWER`.
pub(crate) fn is_too_big(e: &ProtocolError) -> bool {
    matches!((e, too_big(MAX_ANSWER)), (ProtocolError::Http(a), ProtocolError::Http(b)) if *a == b)
}

fn too_big(max: usize) -> ProtocolError {
    ProtocolError::Http(format!("the server's answer is bigger than {} MB", max / (1024 * 1024)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server on this computer that answers one request with `body`, in chunks
    /// and without saying its length first when `chunked`.
    async fn serve(body: Vec<u8>, chunked: bool) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            if chunked {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").await;
                for part in body.chunks(64 * 1024) {
                    let head = format!("{:x}\r\n", part.len());
                    if s.write_all(head.as_bytes()).await.is_err()
                        || s.write_all(part).await.is_err()
                        || s.write_all(b"\r\n").await.is_err()
                    {
                        return;
                    }
                }
                let _ = s.write_all(b"0\r\n\r\n").await;
            } else {
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        let scheme = "http";
        format!("{scheme}://{addr}/")
    }

    async fn get(url: &str) -> Response {
        reqwest::Client::new().get(url).send().await.unwrap()
    }

    #[tokio::test]
    async fn an_answer_within_the_limit_is_read_whole() {
        let url = serve(b"<ok/>".to_vec(), true).await;
        assert_eq!(text_up_to(get(&url).await, 100).await.unwrap(), "<ok/>");
    }

    #[tokio::test]
    async fn a_too_long_answer_is_refused_with_or_without_a_length() {
        let url = serve(vec![b'x'; 300_000], false).await;
        let err = text_up_to(get(&url).await, 200_000).await.unwrap_err();
        assert!(err.to_string().contains("bigger than"), "{err}");
        let url = serve(vec![b'x'; 300_000], true).await;
        let err = text_up_to(get(&url).await, 200_000).await.unwrap_err();
        assert!(err.to_string().contains("bigger than"), "{err}");
    }

    #[tokio::test]
    async fn only_the_start_of_an_error_answer_is_kept() {
        let url = serve(vec![b'e'; MAX_ERROR_TEXT * 3], true).await;
        assert_eq!(error_text(get(&url).await).await.len(), MAX_ERROR_TEXT);
    }
}

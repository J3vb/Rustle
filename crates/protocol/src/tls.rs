//! TLS for IMAP and SMTP: rustls with the system certificate store (rustls-platform-verifier).

use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use rustls_platform_verifier::ConfigVerifierExt;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::ProtocolError;

/// TLS config that trusts the OS certificate store (Windows cert store on Windows).
fn client_config() -> Result<Arc<rustls::ClientConfig>, ProtocolError> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(c) = CONFIG.get() {
        return Ok(c.clone());
    }
    #[expect(deprecated, reason = "ring is the provider Rustle builds with; installing it twice is harmless")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cfg = rustls::ClientConfig::with_platform_verifier().map_err(|e| ProtocolError::Tls(e.to_string()))?;
    Ok(CONFIG.get_or_init(|| Arc::new(cfg)).clone())
}

pub async fn wrap_tls(tcp: TcpStream, host: &str) -> Result<TlsStream<TcpStream>, ProtocolError> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| ProtocolError::Tls(format!("bad server name {host}: {e}")))?;
    TlsConnector::from(client_config()?).connect(name, tcp).await.map_err(|e| ProtocolError::Tls(e.to_string()))
}

/// Either a TLS or a plain TCP stream, so the IMAP client has one concrete type.
#[derive(Debug)]
pub enum MaybeTls {
    Tls(Box<TlsStream<TcpStream>>),
    Plain(TcpStream),
}

impl AsyncRead for MaybeTls {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTls::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
            MaybeTls::Plain(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTls {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            MaybeTls::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
            MaybeTls::Plain(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTls::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
            MaybeTls::Plain(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTls::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
            MaybeTls::Plain(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

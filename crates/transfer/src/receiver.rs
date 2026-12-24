//! The phone's side: read the QR code, show the digits, wait for the accounts.

use std::sync::Arc;

use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{debug, info};
use zeroize::Zeroizing;

use crate::bundle::MAX_BYTES;
use crate::link::{Kind, Link};
use crate::qr::Ticket;
use crate::{Bundle, Code, Limits, TransferError};

/// A connection to the computer that made the QR code. Dropping it hangs up.
pub struct Receiver {
    link: Link,
    until: Instant,
    limits: Limits,
}

impl Receiver {
    /// `scanned`: the text of the QR code, as the camera read it.
    pub async fn connect(scanned: &str, limits: Limits) -> Result<Self, TransferError> {
        let ticket = Arc::new(Ticket::read(scanned)?);
        // The computer can have several addresses and the phone reaches one or two of them:
        // try them together, the first that proves to be the right computer is used.
        let mut trying = JoinSet::new();
        for address in ticket.addresses.clone() {
            let ticket = ticket.clone();
            trying.spawn(async move {
                let stream = TcpStream::connect(address).await.map_err(|_| TransferError::NotReached)?;
                Link::connect(stream, &ticket).await
            });
        }
        let first = async {
            while let Some(tried) = trying.join_next().await {
                match tried {
                    Ok(Ok(link)) => return Some(link),
                    _ => debug!("one address of the computer did not work"),
                }
            }
            None
        };
        let link = timeout(limits.handshake, first).await.ok().flatten();
        let mut link = link.ok_or(TransferError::NotReached)?;
        link.send(Kind::Ready, &[]).await?;
        info!("connected to the computer; waiting for Confirm");
        // A little longer than the computer waits, so its answer comes first.
        let until = Instant::now() + limits.confirm + limits.handshake;
        Ok(Self { link, until, limits })
    }

    /// The digits to show. The user compares them with the computer.
    pub fn code(&self) -> &Code {
        &self.link.code
    }

    /// Wait for Confirm on the computer, then for the accounts. Call [`Self::saved`] after.
    pub async fn receive(&mut self) -> Result<Bundle, TransferError> {
        let mut next = timeout_at(self.until, self.link.receive()).await.map_err(|_| TransferError::Expired)??;
        let mut parts: Vec<Zeroizing<Vec<u8>>> = Vec::new();
        let mut size = 0;
        let end = Instant::now() + self.limits.send;
        loop {
            let (kind, part) = next;
            if kind == Kind::Cancelled && parts.is_empty() {
                return Err(TransferError::Cancelled);
            }
            if !matches!(kind, Kind::Part | Kind::LastPart) {
                return Err(TransferError::Lost);
            }
            size += part.len();
            if size > MAX_BYTES {
                return Err(TransferError::TooBig);
            }
            parts.push(part);
            if kind == Kind::LastPart {
                break;
            }
            next = timeout_at(end, self.link.receive()).await.map_err(|_| TransferError::Lost)??;
        }
        let mut whole = Zeroizing::new(Vec::with_capacity(size));
        parts.iter().for_each(|part| whole.extend_from_slice(part));
        let bundle = Bundle::from_bytes(&whole)?;
        info!(accounts = bundle.accounts.len(), "accounts received from the computer");
        Ok(bundle)
    }

    /// Tell the computer how saving went, so its screen can say so.
    pub async fn saved(mut self, worked: bool) {
        let kind = if worked { Kind::Saved } else { Kind::NotSaved };
        let _ = timeout(self.limits.handshake, async {
            let _ = self.link.send(kind, &[]).await;
            self.link.close().await;
        })
        .await;
    }
}

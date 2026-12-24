//! The computer's side: make the QR code, wait for the phone, send after Confirm.

use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::task::Poll;

use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{debug, info, warn};

use crate::link::{HostKeys, Kind, Link};
use crate::network::LocalNet;
use crate::qr::{MAX_ADDRESSES, Ticket};
use crate::{Bundle, Code, Limits, QrText, TransferError};

/// Devices that may be busy proving they know the QR code at one time, and per device.
/// Someone on the Wi-Fi who keeps lines open cannot keep the phone out from one address.
const MAX_TRYING: usize = 32;
const MAX_TRYING_EACH: usize = 4;

/// A QR code that waits for a phone. Dropping it closes the listener and forgets the keys.
pub struct Offer {
    listeners: Vec<(TcpListener, LocalNet)>,
    keys: Arc<HostKeys>,
    qr: QrText,
    until: Instant,
    limits: Limits,
}

impl Offer {
    /// Listen on the home networks this computer is in.
    pub async fn open(limits: Limits) -> Result<Self, TransferError> {
        Self::open_on(&LocalNet::list(), limits).await
    }

    /// Listen on these addresses only.
    pub async fn open_on(nets: &[LocalNet], limits: Limits) -> Result<Self, TransferError> {
        let mut listeners = Vec::new();
        for net in nets {
            if listeners.len() == MAX_ADDRESSES {
                break;
            }
            match TcpListener::bind(SocketAddrV4::new(net.address, 0)).await {
                Ok(listener) => listeners.push((listener, *net)),
                Err(e) => warn!(error = %e, "could not listen on one of the network addresses"),
            }
        }
        let addresses: Vec<SocketAddrV4> = listeners
            .iter()
            .filter_map(|(l, _)| match l.local_addr() {
                Ok(SocketAddr::V4(address)) => Some(address),
                _ => None,
            })
            .collect();
        if addresses.is_empty() {
            return Err(TransferError::NoNetwork);
        }
        let keys = HostKeys::new()?;
        let qr = Ticket { addresses, public: keys.public, key: keys.key.clone() }.to_text();
        info!(networks = listeners.len(), "waiting for a phone to scan the QR code");
        Ok(Self { listeners, keys: Arc::new(keys), qr, until: Instant::now() + limits.scan, limits })
    }

    pub fn qr(&self) -> &QrText {
        &self.qr
    }

    /// The first device that proves it scanned the QR code. After it, nobody else can connect.
    pub async fn phone(self) -> Result<Connected, TransferError> {
        let until = self.until;
        let limits = self.limits;
        let link = timeout_at(until, self.first()).await.map_err(|_| {
            info!("nobody scanned the QR code in time");
            TransferError::Expired
        })??;
        info!("a phone scanned the QR code");
        Ok(Connected { link, until: Instant::now() + limits.confirm, limits })
    }

    async fn first(self) -> Result<Link, TransferError> {
        // Dropped at the end: whoever was still trying is cut off.
        let mut trying: JoinSet<(IpAddr, Result<Link, TransferError>)> = JoinSet::new();
        let mut busy: Vec<IpAddr> = Vec::new();
        loop {
            tokio::select! {
                (stream, from) = accept(&self.listeners) => {
                    if busy.len() >= MAX_TRYING || busy.iter().filter(|b| **b == from).count() >= MAX_TRYING_EACH {
                        debug!("too many devices at once; one refused");
                        continue;
                    }
                    busy.push(from);
                    let keys = self.keys.clone();
                    let handshake = self.limits.handshake;
                    trying.spawn(async move {
                        let link = timeout(handshake, Link::accept(stream, &keys)).await;
                        (from, link.unwrap_or(Err(TransferError::Expired)))
                    });
                }
                Some(done) = trying.join_next() => {
                    let Ok((from, link)) = done else {
                        warn!("checking a device stopped unexpectedly");
                        return Err(TransferError::Lost);
                    };
                    if let Some(at) = busy.iter().position(|b| *b == from) {
                        busy.swap_remove(at);
                    }
                    match link {
                        Ok(link) => return Ok(link),
                        // The QR code still works: a stranger must not be able to use it up.
                        Err(_) => warn!("a device on the network did not know the QR code"),
                    }
                }
            }
        }
    }
}

/// The next device from the same network, on any of the addresses.
async fn accept(listeners: &[(TcpListener, LocalNet)]) -> (TcpStream, IpAddr) {
    loop {
        let (accepted, net) = std::future::poll_fn(|cx| {
            for (listener, net) in listeners {
                if let Poll::Ready(accepted) = listener.poll_accept(cx) {
                    return Poll::Ready((accepted, net));
                }
            }
            Poll::Pending
        })
        .await;
        match accepted {
            Ok((stream, SocketAddr::V4(from))) if net.holds(*from.ip()) => return (stream, IpAddr::V4(*from.ip())),
            Ok(_) => warn!("a device from another network was refused"),
            Err(e) => {
                debug!(error = %e, "a connection failed before it started");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
}

/// A phone that scanned the QR code. Nothing about the accounts was sent yet.
pub struct Connected {
    link: Link,
    until: Instant,
    limits: Limits,
}

impl Connected {
    /// The digits to show. The user compares them with the phone before Confirm.
    pub fn code(&self) -> &Code {
        &self.link.code
    }

    /// Ends when Confirm took too long or the phone went away; wait for Confirm next to this.
    pub async fn ended(&self) -> TransferError {
        match timeout_at(self.until, self.link.closed()).await {
            Ok(()) => TransferError::Lost,
            Err(_) => TransferError::Expired,
        }
    }

    /// The user pressed Confirm: send the accounts, and wait until the phone has saved them.
    pub async fn send(mut self, bundle: &Bundle) -> Result<(), TransferError> {
        if Instant::now() >= self.until {
            return Err(TransferError::Expired);
        }
        let bytes = bundle.to_bytes()?;
        timeout(self.limits.send, self.link.send_all(&bytes)).await.map_err(|_| TransferError::Lost)??;
        info!(accounts = bundle.accounts.len(), "accounts sent to the phone");
        match timeout(self.limits.send, self.link.receive()).await {
            Ok(Ok((Kind::Saved, _))) => {
                info!("the phone saved the accounts");
                self.link.close().await;
                Ok(())
            }
            Ok(Ok((Kind::NotSaved, _))) => Err(TransferError::NotSaved),
            _ => Err(TransferError::NoAnswer),
        }
    }

    /// The user pressed Cancel: tell the phone, then hang up.
    pub async fn cancel(mut self) {
        info!("transfer to the phone cancelled");
        let _ = timeout(std::time::Duration::from_secs(2), async {
            let _ = self.link.send(Kind::Cancelled, &[]).await;
            self.link.close().await;
        })
        .await;
    }
}

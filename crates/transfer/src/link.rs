//! The encrypted line between the two sides: the Noise handshake, the 6 digits, and messages.
//!
//! On the wire every message is a length (two bytes) and that many encrypted bytes.

use rustle_domain::Secret;
use snow::{Builder, HandshakeState, TransportState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

use crate::TransferError;
use crate::qr::Ticket;

/// The phone knows the computer's key (`NK`) and both know the one-time key (`psk0`).
const PATTERN: &str = "Noise_NKpsk0_25519_AESGCM_SHA256";
/// Both sides must mean the same talk.
const PROLOGUE: &[u8] = b"rustle account transfer 1";

/// Noise's own limit for one message, and what it adds to the text.
const MAX_FRAME: usize = 65_535;
const TAG: usize = 16;
/// Text in one message, after its kind.
const MAX_PART: usize = MAX_FRAME - TAG - 1;
/// A handshake message is short; nothing longer is read from someone unknown.
const MAX_HANDSHAKE: usize = 256;

/// What a message is about: the first byte of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    /// Phone: the keys work, I show the digits.
    Ready = 1,
    /// Computer: a part of the accounts; more follows.
    Part = 2,
    /// Computer: the last part.
    LastPart = 3,
    /// Computer: the user pressed Cancel.
    Cancelled = 4,
    /// Phone: the accounts are saved.
    Saved = 5,
    /// Phone: saving did not work.
    NotSaved = 6,
}

impl Kind {
    fn read(byte: u8) -> Option<Self> {
        [Self::Ready, Self::Part, Self::LastPart, Self::Cancelled, Self::Saved, Self::NotSaved]
            .into_iter()
            .find(|k| *k as u8 == byte)
    }
}

/// The 6 digits both screens show.
#[derive(Clone, PartialEq, Eq)]
pub struct Code(Secret);

impl Code {
    #[cfg(feature = "test-support")]
    pub fn sample() -> Self {
        Self(Secret::new("482913"))
    }

    /// The handshake hash is different for every connection and the same on both sides.
    fn of(handshake_hash: &[u8]) -> Self {
        let mut first = [0; 8];
        first.copy_from_slice(&handshake_hash[..8]);
        Self(Secret::new(format!("{:06}", u64::from_be_bytes(first) % 1_000_000)))
    }

    pub fn digits(&self) -> &str {
        self.0.expose()
    }

    /// Easier to compare: `482 913`.
    pub fn spaced(&self) -> String {
        let (left, right) = self.digits().split_at(3);
        format!("{left} {right}")
    }
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Code(***)")
    }
}

/// The computer's one-time keys for one QR code.
pub(crate) struct HostKeys {
    private: Zeroizing<Vec<u8>>,
    pub public: [u8; 32],
    pub key: Zeroizing<[u8; 32]>,
}

fn builder<'a>() -> Result<Builder<'a>, TransferError> {
    let pattern = PATTERN.parse().map_err(|_| TransferError::Lost)?;
    Builder::new(pattern).prologue(PROLOGUE).map_err(|_| TransferError::Lost)
}

impl HostKeys {
    /// New keys from the system's random numbers.
    pub fn new() -> Result<Self, TransferError> {
        let pair = builder()?.generate_keypair().map_err(|_| TransferError::Lost)?;
        let private = Zeroizing::new(pair.private);
        // The one-time key is a random 32 bytes too: the private half of a pair nobody uses.
        let random = Zeroizing::new(builder()?.generate_keypair().map_err(|_| TransferError::Lost)?.private);
        let public = pair.public.as_slice().try_into().map_err(|_| TransferError::Lost)?;
        let mut key = Zeroizing::new([0; 32]);
        if random.len() != key.len() {
            return Err(TransferError::Lost);
        }
        key.copy_from_slice(&random);
        Ok(Self { private, public, key })
    }
}

/// An encrypted connection both sides have proven the QR code on.
pub(crate) struct Link {
    stream: TcpStream,
    noise: TransportState,
    pub code: Code,
}

impl Link {
    /// The computer's side, with a device that connected. `Ok` only when it knows the QR code
    /// and is really there now: a recording of an earlier phone fails at the last step.
    pub async fn accept(mut stream: TcpStream, keys: &HostKeys) -> Result<Self, TransferError> {
        let mut noise = builder()?
            .local_private_key(&keys.private)
            .and_then(|b| b.psk(0, &keys.key))
            .and_then(Builder::build_responder)
            .map_err(|_| TransferError::Lost)?;
        read_handshake(&mut stream, &mut noise).await?;
        write_handshake(&mut stream, &mut noise).await?;
        let mut link = Self::ready(stream, noise)?;
        match link.receive().await? {
            (Kind::Ready, _) => Ok(link),
            _ => Err(TransferError::Lost),
        }
    }

    /// The phone's side. `Ok` only when the other end is the computer that made the QR code.
    /// The computer counts the phone as connected after [`Kind::Ready`].
    pub async fn connect(mut stream: TcpStream, ticket: &Ticket) -> Result<Self, TransferError> {
        let mut noise = builder()?
            .remote_public_key(&ticket.public)
            .and_then(|b| b.psk(0, &ticket.key))
            .and_then(Builder::build_initiator)
            .map_err(|_| TransferError::Lost)?;
        write_handshake(&mut stream, &mut noise).await?;
        read_handshake(&mut stream, &mut noise).await?;
        Self::ready(stream, noise)
    }

    fn ready(stream: TcpStream, noise: HandshakeState) -> Result<Self, TransferError> {
        let code = Code::of(noise.get_handshake_hash());
        let noise = noise.into_transport_mode().map_err(|_| TransferError::Lost)?;
        Ok(Self { stream, noise, code })
    }

    pub async fn send(&mut self, kind: Kind, text: &[u8]) -> Result<(), TransferError> {
        let mut plain = Zeroizing::new(Vec::with_capacity(1 + text.len()));
        plain.push(kind as u8);
        plain.extend_from_slice(text);
        let mut frame = vec![0; plain.len() + TAG];
        let len = self.noise.write_message(&plain, &mut frame).map_err(|_| TransferError::Lost)?;
        write_frame(&mut self.stream, &frame[..len]).await
    }

    /// Everything of a big text, in parts.
    pub async fn send_all(&mut self, bytes: &[u8]) -> Result<(), TransferError> {
        let mut parts = bytes.chunks(MAX_PART).peekable();
        while let Some(part) = parts.next() {
            let kind = if parts.peek().is_some() { Kind::Part } else { Kind::LastPart };
            self.send(kind, part).await?;
        }
        Ok(())
    }

    /// The next message. Not safe to stop halfway and call again: whoever stops waiting must
    /// let go of the connection (or use [`Self::closed`]).
    pub async fn receive(&mut self) -> Result<(Kind, Zeroizing<Vec<u8>>), TransferError> {
        let frame = read_frame(&mut self.stream, MAX_FRAME).await?;
        let mut plain = Zeroizing::new(vec![0; frame.len()]);
        let len = self.noise.read_message(&frame, &mut plain).map_err(|_| TransferError::Lost)?;
        plain.truncate(len);
        let kind = plain.first().copied().and_then(Kind::read).ok_or(TransferError::Lost)?;
        plain.remove(0);
        Ok((kind, plain))
    }

    /// Ends when the other side hangs up, or says something while it should wait.
    pub async fn closed(&self) {
        let mut byte = [0; 1];
        let _ = self.stream.peek(&mut byte).await;
    }

    /// Say goodbye, so what was sent last still arrives.
    pub async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}

async fn write_handshake(stream: &mut TcpStream, noise: &mut HandshakeState) -> Result<(), TransferError> {
    let mut frame = [0; MAX_HANDSHAKE];
    let len = noise.write_message(&[], &mut frame).map_err(|_| TransferError::Lost)?;
    write_frame(stream, &frame[..len]).await
}

async fn read_handshake(stream: &mut TcpStream, noise: &mut HandshakeState) -> Result<(), TransferError> {
    let frame = read_frame(stream, MAX_HANDSHAKE).await?;
    let mut text = [0; MAX_HANDSHAKE];
    match noise.read_message(&frame, &mut text) {
        Ok(0) => Ok(()),
        _ => Err(TransferError::Lost),
    }
}

async fn write_frame(stream: &mut TcpStream, frame: &[u8]) -> Result<(), TransferError> {
    let len = u16::try_from(frame.len()).map_err(|_| TransferError::TooBig)?;
    // In one go: two small writes would wait on each other on a slow Wi-Fi.
    let mut whole = Vec::with_capacity(2 + frame.len());
    whole.extend_from_slice(&len.to_be_bytes());
    whole.extend_from_slice(frame);
    stream.write_all(&whole).await.map_err(|_| TransferError::Lost)
}

async fn read_frame(stream: &mut TcpStream, most: usize) -> Result<Vec<u8>, TransferError> {
    let len = usize::from(stream.read_u16().await.map_err(|_| TransferError::Lost)?);
    if len == 0 || len > most {
        return Err(TransferError::Lost);
    }
    let mut frame = vec![0; len];
    stream.read_exact(&mut frame).await.map_err(|_| TransferError::Lost)?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_always_six_digits() {
        let code = |first: u64| Code::of(&first.to_be_bytes());
        assert_eq!(code(42).digits(), "000042");
        assert_eq!(code(1_482_913).spaced(), "482 913");
        assert_eq!(format!("{:?}", code(42)), "Code(***)");
    }

    #[test]
    fn every_kind_reads_back() {
        for byte in 0..=u8::MAX {
            assert!(Kind::read(byte).is_none_or(|k| k as u8 == byte));
        }
        assert_eq!((1..=6).filter_map(Kind::read).count(), 6);
        assert_eq!(Kind::read(0), None);
    }

    #[test]
    fn every_qr_code_gets_its_own_keys() {
        let (a, b) = (HostKeys::new().unwrap(), HostKeys::new().unwrap());
        assert_ne!(a.public, b.public);
        assert_ne!(*a.key, *b.key);
        assert_ne!(*a.key, *a.private.as_slice());
    }
}

//! The text in the QR code: where the computer listens, its one-time public key and the
//! one-time key. Only characters a QR code stores compactly (capitals and digits).

use std::net::{Ipv4Addr, SocketAddrV4};

use zeroize::Zeroizing;

use crate::TransferError;
use crate::network::is_local;

/// The number is the version of the QR code and of the talk that follows.
const PREFIX: &str = "RUSTLE1:";
const ANY_PREFIX: &str = "RUSTLE";

/// Enough for a cable, Wi-Fi and one more; each one makes the QR code bigger.
pub(crate) const MAX_ADDRESSES: usize = 3;

const KEY: usize = 32;
const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The text to draw as a QR code. It is a secret while the code works, so `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct QrText(Zeroizing<String>);

impl QrText {
    /// As long as a real one, and good for nothing.
    #[cfg(feature = "test-support")]
    pub fn sample() -> Self {
        Self(Zeroizing::new(format!("{PREFIX}{}", "A2".repeat(67))))
    }

    /// Only for drawing the QR code: never log or store it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for QrText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QrText(***)")
    }
}

/// What the QR code says.
pub(crate) struct Ticket {
    pub addresses: Vec<SocketAddrV4>,
    pub public: [u8; KEY],
    pub key: Zeroizing<[u8; KEY]>,
}

impl Ticket {
    pub fn to_text(&self) -> QrText {
        let mut bytes = Zeroizing::new(Vec::with_capacity(1 + MAX_ADDRESSES * 6 + 2 * KEY));
        let addresses = &self.addresses[..self.addresses.len().min(MAX_ADDRESSES)];
        bytes.push(addresses.len() as u8);
        for address in addresses {
            bytes.extend_from_slice(&address.ip().octets());
            bytes.extend_from_slice(&address.port().to_be_bytes());
        }
        bytes.extend_from_slice(&self.public);
        bytes.extend_from_slice(&*self.key);
        let mut text = Zeroizing::new(String::with_capacity(PREFIX.len() + bytes.len() * 2));
        text.push_str(PREFIX);
        write_base32(&bytes, &mut text);
        QrText(text)
    }

    pub fn read(text: &str) -> Result<Self, TransferError> {
        let text = text.trim();
        let Some(body) = text.strip_prefix(PREFIX) else {
            let newer = text
                .strip_prefix(ANY_PREFIX)
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(n, _)| n.parse::<u32>().is_ok_and(|n| n > 1));
            return Err(if newer { TransferError::Newer } else { TransferError::NotRustle });
        };
        let bytes = read_base32(body).ok_or(TransferError::NotRustle)?;
        let count = usize::from(*bytes.first().ok_or(TransferError::NotRustle)?);
        if count == 0 || count > MAX_ADDRESSES || bytes.len() != 1 + count * 6 + 2 * KEY {
            return Err(TransferError::NotRustle);
        }
        let (addresses, keys) = bytes[1..].split_at(count * 6);
        let addresses: Vec<SocketAddrV4> = addresses
            .as_chunks::<6>()
            .0
            .iter()
            .map(|a| SocketAddrV4::new(Ipv4Addr::new(a[0], a[1], a[2], a[3]), u16::from_be_bytes([a[4], a[5]])))
            .collect();
        // A made-up QR code must not send the phone to a server on the internet.
        if addresses.iter().any(|a| !is_local(*a.ip()) || a.port() == 0) {
            return Err(TransferError::NotRustle);
        }
        let mut public = [0; KEY];
        let mut key = Zeroizing::new([0; KEY]);
        public.copy_from_slice(&keys[..KEY]);
        key.copy_from_slice(&keys[KEY..]);
        Ok(Self { addresses, public, key })
    }
}

fn write_base32(bytes: &[u8], out: &mut String) {
    for chunk in bytes.chunks(5) {
        let mut five = Zeroizing::new([0u8; 8]);
        five[3..3 + chunk.len()].copy_from_slice(chunk);
        let bits = u64::from_be_bytes(*five);
        for i in 0..(chunk.len() * 8).div_ceil(5) {
            out.push(char::from(LETTERS[(bits >> (35 - 5 * i)) as usize & 31]));
        }
    }
}

fn read_base32(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    // Far more than a real one: a QR code holds at most a few thousand characters.
    if text.len() > 256 {
        return None;
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(text.len()));
    let (mut held, mut bits) = (0u32, 0u32);
    for letter in text.bytes() {
        held = held << 5 | LETTERS.iter().position(|l| *l == letter)? as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    // What is left over is filled with zeros, less than one letter of it.
    (bits < 5 && held == 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(addresses: &[&str]) -> Ticket {
        Ticket {
            addresses: addresses.iter().map(|a| a.parse().unwrap()).collect(),
            public: std::array::from_fn(|i| i as u8),
            key: Zeroizing::new(std::array::from_fn(|i| 255 - i as u8)),
        }
    }

    #[test]
    fn base32_is_the_usual_one() {
        for (plain, coded) in
            [("", ""), ("f", "MY"), ("fo", "MZXQ"), ("foo", "MZXW6"), ("foob", "MZXW6YQ"), ("foobar", "MZXW6YTBOI")]
        {
            let mut out = String::new();
            write_base32(plain.as_bytes(), &mut out);
            assert_eq!(out, coded);
            assert_eq!(read_base32(coded).unwrap().as_slice(), plain.as_bytes());
        }
        assert!(read_base32("MZ1").is_none(), "1 is not a letter of it");
        assert!(read_base32("MZ").is_none(), "bits left over");
        assert!(read_base32("A").is_none());
    }

    #[test]
    fn a_qr_text_reads_back_and_stays_small() {
        for addresses in [&["192.168.1.20:50000"][..], &["10.0.0.5:1", "172.16.4.4:65535", "192.168.1.20:50000"]] {
            let made = ticket(addresses);
            let text = made.to_text();
            assert!(text.expose().bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b':'));
            assert!(text.expose().len() <= 154, "a QR code of 41 by 41 squares holds it: {}", text.expose().len());
            let read = Ticket::read(&format!(" {}\n", text.expose())).unwrap();
            assert_eq!((read.addresses, read.public), (made.addresses, made.public));
            assert_eq!(*read.key, *made.key);
        }
    }

    #[test]
    fn other_qr_codes_are_refused() {
        let refused = |text: &str| Ticket::read(text).err();
        for text in ["", "https://example.com", "RUSTLE1:", "RUSTLE1:AAAA", "RUSTLE:ABC", "WIFI:S:home;;", "RUSTLE1:é"]
        {
            assert_eq!(refused(text), Some(TransferError::NotRustle), "{text}");
        }
        assert_eq!(refused("RUSTLE2:ABCDEF"), Some(TransferError::Newer));
        assert_eq!(refused(&format!("RUSTLE1:{}", "A".repeat(100_000))), Some(TransferError::NotRustle));
        let good = ticket(&["192.168.1.20:50000"]).to_text();
        assert_eq!(refused(&good.expose()[..good.expose().len() - 1]), Some(TransferError::NotRustle));
        assert_eq!(refused(&format!("{}A", good.expose())), Some(TransferError::NotRustle));
    }

    #[test]
    fn an_address_on_the_internet_is_refused() {
        for address in ["8.8.8.8:443", "192.168.1.20:0", "169.254.169.254:80", "0.0.0.0:80", "224.0.0.1:80"] {
            let text = ticket(&["192.168.1.21:5000", address]).to_text();
            assert_eq!(Ticket::read(text.expose()).err(), Some(TransferError::NotRustle), "{address}");
        }
    }

    #[test]
    fn debug_shows_no_key() {
        assert_eq!(format!("{:?}", ticket(&["10.0.0.5:1"]).to_text()), "QrText(***)");
    }
}

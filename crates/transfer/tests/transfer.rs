//! The whole transfer over a real local connection: what works, and what an attacker on the
//! same Wi-Fi can and cannot do.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::net::Ipv4Addr;
use std::time::Duration;

use rustle_domain::{AccountConfig, Address, AuthKind, Provider, Secret, Security, ServerConfig};
use rustle_transfer::{
    Bundle, Connected, Limits, LocalNet, MovedAccount, MovedClient, MovedSecret, Offer, QrText, Receiver, TransferError,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::JoinHandle;

const HERE: LocalNet = LocalNet { address: Ipv4Addr::LOCALHOST, netmask: Ipv4Addr::new(255, 0, 0, 0) };

/// A made-up password with something in it that JSON has to escape.
const PASSWORD: &str = "very \"hush\" pass\\word";

fn account(name: &str, secret: Option<MovedSecret>) -> MovedAccount {
    let server = |host: &str, port| ServerConfig { host: host.into(), port, security: Security::Tls };
    MovedAccount {
        config: AccountConfig {
            display_name: name.into(),
            email: format!("{name}@example.org"),
            provider: Provider::Custom,
            username: name.into(),
            auth: AuthKind::Password,
            imap: server("imap.example.org", 993),
            smtp: server("smtp.example.org", 465),
        },
        signature: "Groetjes,\nJan é".into(),
        aliases: vec![Address { name: Some("Jan".into()), email: "jan@example.org".into() }],
        colour: Some("Teal".into()),
        secret,
    }
}

fn bundle() -> Bundle {
    Bundle {
        accounts: vec![
            account("home", Some(MovedSecret::Password(Secret::new(PASSWORD)))),
            account("work", Some(MovedSecret::RefreshToken(Secret::new("token")))),
            account("old", None),
        ],
        google: Some(MovedClient { client_id: "id".into(), client_secret: Some(Secret::new("secret")) }),
        microsoft: None,
    }
}

async fn offer(limits: Limits) -> (QrText, JoinHandle<Result<Connected, TransferError>>) {
    let offer = Offer::open_on(&[HERE], limits).await.unwrap();
    (offer.qr().clone(), tokio::spawn(offer.phone()))
}

/// Both sides after scanning.
async fn scanned(limits: Limits) -> (Connected, Receiver) {
    let (qr, computer) = offer(limits).await;
    let phone = Receiver::connect(qr.expose(), limits).await.unwrap();
    (computer.await.unwrap().unwrap(), phone)
}

/// The addresses, public key and one-time key in a QR text.
fn opened(qr: &str) -> (u16, Vec<u8>) {
    let (mut held, mut bits, mut bytes) = (0u32, 0, Vec::new());
    for letter in qr.strip_prefix("RUSTLE1:").unwrap().bytes() {
        held = held << 5 | u32::from(if letter.is_ascii_uppercase() { letter - b'A' } else { letter - b'2' + 26 });
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    (u16::from_be_bytes([bytes[5], bytes[6]]), bytes)
}

fn port(qr: &QrText) -> u16 {
    opened(qr.expose()).0
}

/// The same QR text with some bytes changed.
fn altered(qr: &QrText, change: impl FnOnce(&mut Vec<u8>)) -> String {
    let mut bytes = opened(qr.expose()).1;
    change(&mut bytes);
    let mut text = String::from("RUSTLE1:");
    for chunk in bytes.chunks(5) {
        let bits = chunk.iter().enumerate().fold(0u64, |all, (i, b)| all | u64::from(*b) << (32 - 8 * i));
        for i in 0..(chunk.len() * 8).div_ceil(5) {
            text.push(char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[(bits >> (35 - 5 * i)) as usize & 31]));
        }
    }
    text
}

const PSK_START: usize = 1 + 6 + 32;

#[tokio::test]
async fn the_accounts_arrive_as_they_were() {
    let (computer, mut phone) = scanned(Limits::default()).await;
    assert_eq!(computer.code().digits(), phone.code().digits());
    assert_eq!(computer.code().digits().len(), 6);
    let sending = tokio::spawn(async move { computer.send(&bundle()).await });
    assert_eq!(phone.receive().await.unwrap(), bundle());
    assert!(!sending.is_finished(), "done only when the phone has saved them");
    phone.saved(true).await;
    assert_eq!(sending.await.unwrap(), Ok(()));
}

/// Bigger than one message of the protocol.
#[tokio::test]
async fn a_long_signature_arrives_whole() {
    let mut big = bundle();
    big.accounts[0].signature = "é".repeat(300_000);
    let (computer, mut phone) = scanned(Limits::default()).await;
    let expected = big.clone();
    let sending = tokio::spawn(async move { computer.send(&big).await });
    assert!(phone.receive().await.unwrap() == expected);
    phone.saved(true).await;
    assert_eq!(sending.await.unwrap(), Ok(()));

    let mut too_big = bundle();
    too_big.accounts[0].signature = "x".repeat(5_000_000);
    let (computer, _phone) = scanned(Limits::default()).await;
    assert_eq!(computer.send(&too_big).await, Err(TransferError::TooBig));
}

#[tokio::test]
async fn nothing_is_sent_before_confirm() {
    let (computer, mut phone) = scanned(Limits::default()).await;
    let waited = tokio::time::timeout(Duration::from_millis(300), phone.receive()).await;
    assert!(waited.is_err(), "the phone hears nothing while the digits are compared");
    drop(computer);
}

#[tokio::test]
async fn cancel_reaches_the_phone() {
    let (computer, mut phone) = scanned(Limits::default()).await;
    computer.cancel().await;
    assert_eq!(phone.receive().await.unwrap_err(), TransferError::Cancelled);
}

#[tokio::test]
async fn a_phone_that_cannot_save_or_goes_away_is_told_to_the_user() {
    let (computer, mut phone) = scanned(Limits::default()).await;
    let sending = tokio::spawn(async move { computer.send(&bundle()).await });
    phone.receive().await.unwrap();
    phone.saved(false).await;
    assert_eq!(sending.await.unwrap(), Err(TransferError::NotSaved));

    let (computer, mut phone) = scanned(Limits::default()).await;
    let sending = tokio::spawn(async move { computer.send(&bundle()).await });
    phone.receive().await.unwrap();
    drop(phone);
    assert_eq!(sending.await.unwrap(), Err(TransferError::NoAnswer));

    let (computer, phone) = scanned(Limits::default()).await;
    drop(phone);
    assert_eq!(computer.ended().await, TransferError::Lost, "before Confirm");
}

#[tokio::test]
async fn a_qr_code_works_for_one_phone_only() {
    let (qr, computer) = offer(Limits::default()).await;
    let first = Receiver::connect(qr.expose(), Limits::default()).await.unwrap();
    let computer = computer.await.unwrap().unwrap();
    let second = Receiver::connect(qr.expose(), Limits::default()).await;
    assert_eq!(second.err(), Some(TransferError::NotReached));
    assert_eq!(first.code().digits(), computer.code().digits(), "the first one is not disturbed");
}

#[tokio::test]
async fn the_qr_code_and_the_digits_run_out() {
    let limits = Limits { scan: Duration::from_millis(100), ..Default::default() };
    let (qr, computer) = offer(limits).await;
    assert_eq!(computer.await.unwrap().err(), Some(TransferError::Expired));
    assert_eq!(Receiver::connect(qr.expose(), limits).await.err(), Some(TransferError::NotReached));

    let limits = Limits { confirm: Duration::from_millis(100), ..Default::default() };
    let (computer, _phone) = scanned(limits).await;
    assert_eq!(computer.ended().await, TransferError::Expired);
    assert_eq!(computer.send(&bundle()).await, Err(TransferError::Expired), "too late for Confirm");
}

/// Someone on the Wi-Fi without the QR code gets nothing, and does not use the code up.
#[tokio::test]
async fn a_stranger_gets_nothing_and_does_not_block_the_phone() {
    let (qr, computer) = offer(Limits::default()).await;
    for bytes in [&b""[..], b"GET / HTTP/1.1\r\n\r\n", &[0, 0], &[255; 4000], &[0, 48, 1, 2, 3]] {
        let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, port(&qr))).await.unwrap();
        stranger.write_all(bytes).await.unwrap();
        stranger.shutdown().await.unwrap();
        let mut answer = Vec::new();
        let _ = stranger.read_to_end(&mut answer).await;
        assert!(answer.is_empty(), "no answer to a stranger");
    }
    // Knows the address and even the public key, but not the one-time key.
    let guessed = altered(&qr, |b| b[PSK_START] ^= 1);
    assert_eq!(Receiver::connect(&guessed, Limits::default()).await.err(), Some(TransferError::NotReached));

    let phone = Receiver::connect(qr.expose(), Limits::default()).await.unwrap();
    let computer = computer.await.unwrap().unwrap();
    assert_eq!(phone.code().digits(), computer.code().digits());
}

/// Lines that are opened and left silent, from one address.
#[tokio::test]
async fn silent_lines_do_not_keep_the_phone_out() {
    let limits = Limits { handshake: Duration::from_millis(300), ..Default::default() };
    let (qr, computer) = offer(limits).await;
    let mut lines = Vec::new();
    for _ in 0..20 {
        lines.push(TcpStream::connect((Ipv4Addr::LOCALHOST, port(&qr))).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let phone = Receiver::connect(qr.expose(), Limits::default()).await.unwrap();
    assert_eq!(phone.code().digits(), computer.await.unwrap().unwrap().code().digits());
}

#[tokio::test]
async fn a_device_from_another_network_is_refused() {
    // 127.0.0.0/30 is this "home network"; 127.0.0.9 is outside it.
    let net = LocalNet { netmask: Ipv4Addr::new(255, 255, 255, 252), ..HERE };
    let offer = Offer::open_on(&[net], Limits::default()).await.unwrap();
    let qr = offer.qr().clone();
    let computer = tokio::spawn(offer.phone());
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind((Ipv4Addr::new(127, 0, 0, 9), 0).into()).unwrap();
    let mut outside = socket.connect((Ipv4Addr::LOCALHOST, port(&qr)).into()).await.unwrap();
    let end = tokio::time::timeout(Duration::from_secs(5), outside.read(&mut [0; 8])).await.unwrap();
    assert!(matches!(end, Ok(0) | Err(_)), "hung up at once");
    assert!(Receiver::connect(qr.expose(), Limits::default()).await.is_ok(), "inside it works");
    assert!(computer.await.unwrap().is_ok());
}

#[tokio::test]
async fn no_home_network_is_said_so() {
    assert_eq!(Offer::open_on(&[], Limits::default()).await.err(), Some(TransferError::NoNetwork));
}

/// Someone who photographed the QR code and is faster than the phone: the computer shows
/// digits, but the phone shows none, so there is nothing to confirm.
#[tokio::test]
async fn a_thief_with_the_qr_code_leaves_the_phone_without_digits() {
    let (qr, computer) = offer(Limits::default()).await;
    let _thief = Receiver::connect(qr.expose(), Limits::default()).await.unwrap();
    let _computer = computer.await.unwrap().unwrap();
    assert_eq!(Receiver::connect(qr.expose(), Limits::default()).await.err(), Some(TransferError::NotReached));
}

/// A thief with the QR code who pretends to be the computer: the phone checks the computer's
/// own key, which is not in the QR code itself (only its public half is).
#[tokio::test]
async fn nobody_can_pretend_to_be_the_computer() {
    let (qr, computer) = offer(Limits::default()).await;
    let (fake_qr, fake) = offer(Limits::default()).await;
    let (_, fake_bytes) = opened(fake_qr.expose());
    // The address of the fake one and even the same one-time key, but the real public key.
    let real = opened(qr.expose()).1;
    let mixed = altered(&fake_qr, |b| b[7..39].copy_from_slice(&real[7..39]));
    assert_ne!(fake_bytes[7..39], real[7..39]);
    assert_eq!(Receiver::connect(&mixed, Limits::default()).await.err(), Some(TransferError::NotReached));
    computer.abort();
    fake.abort();
}

/// Someone between the two sides who passes everything on, and may change it.
async fn between(to: u16, change_at: Option<usize>) -> (u16, JoinHandle<(Vec<u8>, Vec<u8>)>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let at = listener.local_addr().unwrap().port();
    let work = tokio::spawn(async move {
        let (phone, _) = listener.accept().await.unwrap();
        let computer = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).await.unwrap();
        let (mut phone_in, mut phone_out) = phone.into_split();
        let (mut computer_in, mut computer_out) = computer.into_split();
        let up = async {
            let (mut seen, mut buf) = (Vec::new(), [0; 1000]);
            while let Ok(n @ 1..) = phone_in.read(&mut buf).await {
                seen.extend_from_slice(&buf[..n]);
                if computer_out.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            let _ = computer_out.shutdown().await;
            seen
        };
        let down = async {
            let (mut seen, mut buf) = (Vec::new(), [0; 1000]);
            while let Ok(n @ 1..) = computer_in.read(&mut buf).await {
                let start = seen.len();
                seen.extend_from_slice(&buf[..n]);
                if let Some(place) = change_at.filter(|p| (start..start + n).contains(p)) {
                    buf[place - start] ^= 1;
                }
                if phone_out.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            let _ = phone_out.shutdown().await;
            seen
        };
        tokio::join!(up, down)
    });
    (at, work)
}

fn through(qr: &QrText, port: u16) -> String {
    altered(qr, |b| b[5..7].copy_from_slice(&port.to_be_bytes()))
}

#[tokio::test]
async fn a_listener_on_the_wifi_reads_nothing() {
    let (qr, computer) = offer(Limits::default()).await;
    let (at, seen) = between(port(&qr), None).await;
    let mut phone = Receiver::connect(&through(&qr, at), Limits::default()).await.unwrap();
    let computer = computer.await.unwrap().unwrap();
    let digits = computer.code().digits().to_string();
    let sending = tokio::spawn(async move { computer.send(&bundle()).await });
    assert_eq!(phone.receive().await.unwrap(), bundle());
    phone.saved(true).await;
    sending.await.unwrap().unwrap();
    let (up, down) = seen.await.unwrap();
    assert!(down.len() > 4096, "the accounts went over this line");
    let key = &opened(qr.expose()).1[PSK_START..];
    for (name, words) in
        [("password", &b"hush"[..]), ("address", b"example"), ("digits", digits.as_bytes()), ("key", key)]
    {
        for side in [&up, &down] {
            assert!(!side.windows(words.len()).any(|w| w == words), "the {name} can be read");
        }
    }
}

/// One changed bit anywhere, and the phone takes nothing over.
#[tokio::test]
async fn a_changed_byte_stops_the_transfer() {
    // In the length, the handshake, the first message and its check at the end.
    for place in [0, 1, 2, 40, 49, 50, 51, 60, 2000, 4163] {
        let limits =
            Limits { confirm: Duration::from_millis(400), send: Duration::from_millis(400), ..Limits::default() };
        let limits = Limits { handshake: Duration::from_millis(400), ..limits };
        let (qr, computer) = offer(limits).await;
        let (at, seen) = between(port(&qr), Some(place)).await;
        let received = async {
            let mut phone = Receiver::connect(&through(&qr, at), limits).await?;
            let computer = computer.await.unwrap()?;
            let sending = tokio::spawn(async move { computer.send(&bundle()).await });
            let got = phone.receive().await;
            drop(phone);
            assert!(sending.await.unwrap().is_err());
            got
        };
        assert!(received.await.is_err(), "byte {place}");
        seen.abort();
    }
}

/// The first message of a real phone, recorded and played again for the same QR code.
#[tokio::test]
async fn a_recording_of_a_phone_does_not_use_up_the_code() {
    let (qr, computer) = offer(Limits { handshake: Duration::from_millis(300), ..Default::default() }).await;
    let tap = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let phone = tokio::spawn({
        let text = through(&qr, tap.local_addr().unwrap().port());
        async move { Receiver::connect(&text, Limits::default()).await.err() }
    });
    let (mut line, _) = tap.accept().await.unwrap();
    let mut first = vec![0; 2 + 48];
    line.read_exact(&mut first).await.unwrap();
    drop(line);
    assert_eq!(phone.await.unwrap(), Some(TransferError::NotReached));

    let mut replay = TcpStream::connect((Ipv4Addr::LOCALHOST, port(&qr))).await.unwrap();
    replay.write_all(&first).await.unwrap();
    replay.write_all(&[0; 40]).await.unwrap();
    let mut answer = Vec::new();
    let _ = replay.read_to_end(&mut answer).await;

    let phone = Receiver::connect(qr.expose(), Limits::default()).await.unwrap();
    assert_eq!(phone.code().digits(), computer.await.unwrap().unwrap().code().digits());
}

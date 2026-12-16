//! The real PDF helper: `rustle --pdf-worker` reads a PDF on stdin and answers on
//! stdout. On Windows it must also have dropped to low integrity.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A one-page PDF with a black square, with a valid xref table.
fn one_page_pdf() -> Vec<u8> {
    let content = "0 0 0 rg 100 400 200 200 re f";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 800] /Contents 4 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
    );
    pdf
}

/// Run the helper with `pdf` drawn at 320 pixels wide; returns its stdout.
fn ask(pdf: &[u8]) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rustle"))
        .arg("--pdf-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&320f32.to_le_bytes()).unwrap();
    stdin.write_all(pdf).unwrap();
    drop(stdin);
    let start = Instant::now();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(start.elapsed() < Duration::from_secs(20), "the helper took {:?}", start.elapsed());
    out.stdout
}

#[test]
fn the_helper_draws_a_pdf() {
    let out = ask(&one_page_pdf());
    assert_eq!(&out[..5], b"RPDF1");
    assert_eq!(out[6], 0, "drawn, not an error: {:?}", String::from_utf8_lossy(&out));
    let total = u32::from_le_bytes(out[7..11].try_into().unwrap());
    let count = u32::from_le_bytes(out[11..15].try_into().unwrap());
    assert_eq!((total, count), (1, 1));
    assert!(out.windows(4).any(|w| w == b"\x89PNG"), "a PNG page is in the reply");
}

#[test]
fn the_helper_answers_garbage_with_a_reason() {
    let out = ask(b"this is not a PDF at all");
    assert_eq!(&out[..5], b"RPDF1");
    assert_eq!(out[6], 1, "an error reply");
}

/// Security: on Windows the helper must run at low integrity before it reads the PDF.
#[test]
fn the_helper_drops_its_rights_on_windows() {
    let out = ask(&one_page_pdf());
    assert_eq!(out[5] == 1, cfg!(windows), "sandboxed flag");
}

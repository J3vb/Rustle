//! The bytes that go between Rustle and its PDF helper process: a request in,
//! a reply out. The reply is checked hard, because the helper may have been fooled.

use super::{MAX_BYTES, MAX_PAGE_PIXELS, MAX_PAGES, MAX_SHOWN_HEIGHT, PdfPage, PdfPreview};

const MAGIC: &[u8; 5] = b"RPDF1";
/// The longest reason text a failed helper may send back.
const MAX_REASON: usize = 300;

/// The request: the width to draw at, then the PDF itself. Making room for the
/// width may copy the PDF once; the copy is freed straight away.
pub fn encode_request(width: f32, mut data: Vec<u8>) -> Vec<u8> {
    data.splice(0..0, width.to_le_bytes());
    data
}

pub fn decode_request(mut bytes: Vec<u8>) -> Result<(f32, Vec<u8>), String> {
    if bytes.len() < 4 {
        return Err("empty request".into());
    }
    let width = f32::from_le_bytes(bytes[..4].try_into().expect("4 bytes"));
    if !width.is_finite() || !(16.0..=4096.0).contains(&width) {
        return Err("bad width".into());
    }
    bytes.drain(..4);
    if bytes.len() > MAX_BYTES {
        return Err("the PDF is too big to preview".into());
    }
    Ok((width, bytes))
}

/// How locked down the helper was when it read the PDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rights {
    /// The user's own rights (only outside Windows).
    Full = 0,
    /// Low integrity: cannot write the user's files.
    Low = 1,
    /// Low integrity in an AppContainer with no capabilities: cannot read the
    /// user's files or use the network either.
    Contained = 2,
}

/// What the helper says back, with how locked down it was.
pub fn encode_reply(rights: Rights, result: &Result<PdfPreview, String>) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.push(rights as u8);
    match result {
        Ok(p) => {
            out.push(0);
            put_u32(&mut out, p.total_pages as u32);
            put_u32(&mut out, p.pages.len() as u32);
            for page in &p.pages {
                put_u32(&mut out, page.number as u32);
                out.extend_from_slice(&page.width.to_le_bytes());
                out.extend_from_slice(&page.height.to_le_bytes());
                put_u32(&mut out, page.png.len() as u32);
                out.extend_from_slice(&page.png);
            }
        }
        Err(reason) => {
            out.push(1);
            let reason: String = reason.chars().take(MAX_REASON).collect();
            put_u32(&mut out, reason.len() as u32);
            out.extend_from_slice(reason.as_bytes());
        }
    }
    out
}

/// A decoded reply: how locked down the helper was, and what it drew.
pub struct Reply {
    pub rights: Rights,
    pub result: Result<PdfPreview, String>,
}

/// Read a reply. Anything that does not fit the format, or pages larger than the
/// helper may draw, is refused as a whole.
pub fn decode_reply(bytes: &[u8]) -> Result<Reply, String> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(MAGIC.len())? != MAGIC {
        return Err("the PDF helper sent something unexpected".into());
    }
    let rights = match r.u8()? {
        0 => Rights::Full,
        1 => Rights::Low,
        2 => Rights::Contained,
        _ => return Err("bad reply".into()),
    };
    let result = match r.u8()? {
        0 => Ok(read_pages(&mut r)?),
        1 => {
            let len = r.u32()? as usize;
            if len > MAX_REASON * 4 {
                return Err("bad reply".into());
            }
            let text: String = String::from_utf8_lossy(r.take(len)?).chars().filter(|c| !c.is_control()).collect();
            // No direction marks either: they could make the note read differently.
            Err(crate::attachments::display_name(&text))
        }
        _ => return Err("bad reply".into()),
    };
    if r.at != bytes.len() {
        return Err("bad reply: extra bytes".into());
    }
    Ok(Reply { rights, result })
}

fn read_pages(r: &mut Reader) -> Result<PdfPreview, String> {
    let total_pages = r.u32()? as usize;
    let count = r.u32()? as usize;
    if count == 0 || count > MAX_PAGES || total_pages < count {
        return Err("bad reply: page count".into());
    }
    let mut pages = Vec::with_capacity(count);
    let mut last = 0;
    for _ in 0..count {
        let number = r.u32()? as usize;
        let width = r.f32()?;
        let height = r.f32()?;
        let len = r.u32()? as usize;
        let png = r.take(len)?.to_vec();
        let sane = |v: f32| v.is_finite() && v > 0.0 && v <= MAX_SHOWN_HEIGHT;
        if number <= last || number > total_pages || !sane(width) || !sane(height) {
            return Err("bad reply: page".into());
        }
        last = number;
        let size = imagesize::blob_size(&png).map_err(|_| "bad reply: not a picture")?;
        if !matches!(imagesize::image_type(&png), Ok(imagesize::ImageType::Png))
            || size.width == 0
            || size.height == 0
            || png.len() > MAX_PAGE_PNG_BYTES
            || (size.width as f64) * (size.height as f64) > MAX_PAGE_PIXELS as f64 * 1.02
            || !safe_png_chunks(&png)
        {
            return Err("bad reply: picture too big".into());
        }
        pages.push(PdfPage { png, width, height, number });
    }
    Ok(PdfPreview { pages, total_pages })
}

/// Hard cap on a single rendered page PNG from the sandboxed PDF worker.
const MAX_PAGE_PNG_BYTES: usize = 24 * 1024 * 1024;

/// Walk PNG chunks to reject truncated/malformed containers, animated PNGs (`acTL`/`fcTL`/`fdAT`),
/// and compressed metadata bomb chunks (`zTXt`/`iCCP`/`iTXt`) before parent-process decode.
fn safe_png_chunks(png: &[u8]) -> bool {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if png.get(..8) != Some(SIG.as_slice()) {
        return false;
    }
    let mut at = 8usize;
    let mut saw_ihdr = false;
    while at < png.len() {
        let Some(len_bytes) = png.get(at..at + 4) else { return false };
        let Some(kind) = png.get(at + 4..at + 8) else { return false };
        let len = u32::from_be_bytes([len_bytes[0], len_bytes[1], len_bytes[2], len_bytes[3]]) as usize;
        let Some(next) = at.checked_add(12).and_then(|n| n.checked_add(len)) else { return false };
        if next > png.len() {
            return false;
        }
        if matches!(kind, b"acTL" | b"fcTL" | b"fdAT" | b"zTXt" | b"iCCP" | b"iTXt") {
            return false;
        }
        if kind == b"IHDR" {
            saw_ihdr = true;
        }
        if kind == b"IEND" {
            return saw_ihdr && next == png.len();
        }
        at = next;
    }
    false
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.bytes.len()).ok_or("bad reply: cut short")?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::{render_preview, tests::sample_pdf};

    #[test]
    fn a_request_goes_through() {
        let (w, data) = decode_request(encode_request(640.0, b"%PDF".to_vec())).unwrap();
        assert_eq!((w, data.as_slice()), (640.0, &b"%PDF"[..]));
        assert!(decode_request(encode_request(f32::NAN, b"x".to_vec())).is_err());
        assert!(decode_request(vec![1, 2]).is_err());
    }

    #[test]
    fn a_drawn_pdf_goes_through() {
        let preview = render_preview(sample_pdf(), 340.0);
        let reply = decode_reply(&encode_reply(Rights::Contained, &preview)).unwrap();
        assert_eq!(reply.rights, Rights::Contained);
        let p = reply.result.unwrap();
        assert_eq!((p.total_pages, p.pages.len()), (2, 2));
        assert_eq!(p.pages[1].number, 2);
        assert_eq!(p.pages[0].png, preview.unwrap().pages[0].png);
    }

    #[test]
    fn a_reason_goes_through_without_control_characters() {
        let reply = decode_reply(&encode_reply(Rights::Full, &Err("not a PDF\u{1b}[2J".into()))).unwrap();
        assert_eq!(reply.rights, Rights::Full);
        assert_eq!(reply.result.err().unwrap(), "not a PDF[2J");
        let reply = decode_reply(&encode_reply(Rights::Low, &Err("safe\u{202E}fdp.exe".into()))).unwrap();
        assert_eq!(reply.result.err().unwrap(), "safefdp.exe", "no direction marks");
    }

    /// The helper may be under an attacker's control: its reply must not make
    /// Rustle read past the end, take a huge picture or more pages than asked.
    #[test]
    fn a_bad_reply_is_refused() {
        let good = encode_reply(Rights::Low, &render_preview(sample_pdf(), 340.0));
        for cut in [0, 3, 6, 7, 15, 40, good.len() - 1] {
            assert!(decode_reply(&good[..cut]).is_err(), "cut at {cut}");
        }
        let mut extra = good.clone();
        extra.push(0);
        assert!(decode_reply(&extra).is_err(), "extra bytes");
        let mut rights = good.clone();
        rights[MAGIC.len()] = 3;
        assert!(decode_reply(&rights).is_err(), "unknown rights");

        let mut too_many = MAGIC.to_vec();
        too_many.extend_from_slice(&[1, 0]);
        put_u32(&mut too_many, 100);
        put_u32(&mut too_many, (MAX_PAGES + 1) as u32);
        assert!(decode_reply(&too_many).is_err(), "more pages than the helper may draw");

        let mut huge_len = MAGIC.to_vec();
        huge_len.extend_from_slice(&[1, 0]);
        put_u32(&mut huge_len, 1);
        put_u32(&mut huge_len, 1);
        put_u32(&mut huge_len, 1);
        huge_len.extend_from_slice(&100f32.to_le_bytes());
        huge_len.extend_from_slice(&100f32.to_le_bytes());
        put_u32(&mut huge_len, u32::MAX);
        assert!(decode_reply(&huge_len).is_err(), "a length past the end");

        let mut not_png = huge_len[..huge_len.len() - 4].to_vec();
        put_u32(&mut not_png, 4);
        not_png.extend_from_slice(b"GIF8");
        assert!(decode_reply(&not_png).is_err(), "not a PNG");
    }

    #[test]
    fn a_picture_bigger_than_allowed_is_refused() {
        // A PNG header that says 20000 x 20000 pixels.
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        png.extend_from_slice(&20_000u32.to_be_bytes());
        png.extend_from_slice(&20_000u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        let preview =
            PdfPreview { pages: vec![PdfPage { png, width: 640.0, height: 640.0, number: 1 }], total_pages: 1 };
        assert!(decode_reply(&encode_reply(Rights::Low, &Ok(preview))).is_err());

        // Helper to wrap raw PNG chunks with minimal signature + IHDR + extra chunk + IEND.
        let make_png = |w: u32, h: u32, extra: Option<&[u8; 4]>| {
            let mut p = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
            p.extend_from_slice(&13u32.to_be_bytes());
            p.extend_from_slice(b"IHDR");
            p.extend_from_slice(&w.to_be_bytes());
            p.extend_from_slice(&h.to_be_bytes());
            p.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
            if let Some(chunk) = extra {
                p.extend_from_slice(&0u32.to_be_bytes());
                p.extend_from_slice(chunk);
                p.extend_from_slice(&[0; 4]);
            }
            p.extend_from_slice(&0u32.to_be_bytes());
            p.extend_from_slice(b"IEND");
            p.extend_from_slice(&[0; 4]);
            p
        };
        for bad in [
            make_png(0, 100, None),
            make_png(100, 0, None),
            make_png(100, 100, Some(b"acTL")),
            make_png(100, 100, Some(b"zTXt")),
            make_png(100, 100, Some(b"iCCP")),
            make_png(100, 100, Some(b"iTXt")),
        ] {
            let preview = PdfPreview {
                pages: vec![PdfPage { png: bad, width: 100.0, height: 100.0, number: 1 }],
                total_pages: 1,
            };
            assert!(decode_reply(&encode_reply(Rights::Low, &Ok(preview))).is_err());
        }
    }
}

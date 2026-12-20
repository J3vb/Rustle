//! Raster formats and decoded-size limits shared by reading, printing, and previews.

use imagesize::ImageType;

/// Most pixels a picture may have: 25 million, 100 MB once decoded.
const MAX_PIXELS: u64 = 25_000_000;
/// Most memory all frames of a moving picture may take once decoded.
const MAX_DECODED: u64 = 256 * 1024 * 1024;
const MAX_FRAMES: u64 = 1_000;

/// The real type of a picture that is safe to decode and draw, read from its bytes,
/// never from the type the sender wrote. None for everything else:
/// - SVG: a drawing can point at files and network shares, and Windows then sends
///   the user's login to that share.
/// - pictures with so many pixels or frames that decoding them uses up the memory.
pub fn drawable(data: &[u8]) -> Option<&'static str> {
    let (kind, _) = drawable_type(data)?;
    match kind {
        ImageType::Png => Some("image/png"),
        ImageType::Jpeg => Some("image/jpeg"),
        ImageType::Gif => Some("image/gif"),
        ImageType::Webp => Some("image/webp"),
        ImageType::Bmp => Some("image/bmp"),
        ImageType::Tiff => Some("image/tiff"),
        _ => None,
    }
}

pub(crate) fn drawable_type(data: &[u8]) -> Option<(ImageType, imagesize::ImageSize)> {
    let kind = imagesize::image_type(data).ok()?;
    let size = imagesize::blob_size(data).ok()?;
    let pixels = (size.width as u64).saturating_mul(size.height as u64);
    if pixels == 0 || pixels > MAX_PIXELS {
        return None;
    }
    let (frames, max_frame_pixels) = match kind {
        ImageType::Gif => gif_frame_stats(data)?,
        ImageType::Webp => webp_frame_stats(data)?,
        ImageType::Png | ImageType::Jpeg | ImageType::Bmp | ImageType::Tiff => (1, pixels),
        _ => return None,
    };
    let worst = pixels.max(max_frame_pixels);
    (worst <= MAX_PIXELS && frames <= MAX_FRAMES && worst.saturating_mul(4).saturating_mul(frames) <= MAX_DECODED)
        .then_some((kind, size))
}

/// Walk length-prefixed sub-blocks through their zero terminator. A complete
/// first chunk alone is not enough for the image decoder to show the frame.
fn after_blocks(mut data: &[u8]) -> Option<&[u8]> {
    loop {
        let len = usize::from(*data.first()?);
        data = data.get(1 + len..)?;
        if len == 0 {
            return Some(data);
        }
    }
}

/// Count the frames in a complete GIF and find the largest frame area.
fn gif_frame_stats(data: &[u8]) -> Option<(u64, u64)> {
    let palette = |flags: u8| if flags & 0x80 == 0 { 0 } else { 6usize << (flags & 7) };
    let header = data.get(..13)?;
    let mut next = data.get(13 + palette(header[10])..);
    let mut frames = 0u64;
    let mut max_frame_pixels = 0;
    while let Some(rest) = next {
        match rest.first() {
            Some(0x21) => next = rest.get(2..).and_then(after_blocks),
            Some(0x2c) => {
                let descriptor = rest.get(..10)?;
                let width = u64::from(u16::from_le_bytes([descriptor[5], descriptor[6]]));
                let height = u64::from(u16::from_le_bytes([descriptor[7], descriptor[8]]));
                let frame_pixels = width * height;
                if frame_pixels == 0 || frame_pixels > MAX_PIXELS || frames >= MAX_FRAMES {
                    return None;
                }
                let image = rest.get(10 + palette(descriptor[9])..)?;
                if !matches!(image, [2..=8, 1..=255, ..]) {
                    return None;
                }
                next = after_blocks(&image[1..]);
                frames += 1;
                max_frame_pixels = max_frame_pixels.max(frame_pixels);
            }
            Some(0x3b) => return (frames != 0).then_some((frames, max_frame_pixels)),
            _ => return None,
        }
    }
    None
}

/// Inspect a `VP8 ` or `VP8L` bitstream chunk payload and return its pixel area.
/// Returns `None` if malformed or over `MAX_PIXELS`.
fn webp_bitstream_pixels(fourcc: &[u8], payload: &[u8]) -> Option<u64> {
    match fourcc {
        b"VP8 " => {
            if payload.len() < 10 {
                return None;
            }
            // Keyframes carry the 3-byte sync code 0x9D 0x01 0x2A followed by 14-bit width & height.
            if payload[0] & 1 == 0 {
                if payload[3..6] != [0x9D, 0x01, 0x2A] {
                    return None;
                }
                let w = (u16::from_le_bytes([payload[6], payload[7]]) & 0x3FFF) as u64;
                let h = (u16::from_le_bytes([payload[8], payload[9]]) & 0x3FFF) as u64;
                let px = w.saturating_mul(h);
                if px == 0 || px > MAX_PIXELS {
                    return None;
                }
                return Some(px);
            }
            Some(0)
        }
        b"VP8L" => {
            if payload.len() < 5 || payload[0] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
            let w = ((bits & 0x3FFF) + 1) as u64;
            let h = (((bits >> 14) & 0x3FFF) + 1) as u64;
            let px = w.saturating_mul(h);
            (px <= MAX_PIXELS).then_some(px)
        }
        _ => Some(0),
    }
}

/// How many pictures a WebP holds and its largest animation/bitstream frame area.
fn webp_frame_stats(data: &[u8]) -> Option<(u64, u64)> {
    let mut at = 12usize;
    let mut frames = 0u64;
    let mut max_frame_pixels = 0u64;
    while at + 8 <= data.len() {
        let fourcc = &data[at..at + 4];
        let len = u32::from_le_bytes(data[at + 4..at + 8].try_into().ok()?) as usize;
        let payload_end = at.checked_add(8)?.checked_add(len)?;
        let payload = data.get(at + 8..payload_end)?;
        if fourcc == b"ANMF" {
            frames = frames.saturating_add(1);
            if len < 16 {
                return None;
            }
            let fw = (u32::from_le_bytes([payload[6], payload[7], payload[8], 0]) + 1) as u64;
            let fh = (u32::from_le_bytes([payload[9], payload[10], payload[11], 0]) + 1) as u64;
            let frame_pixels = fw.saturating_mul(fh);
            if frame_pixels > MAX_PIXELS {
                return None;
            }
            max_frame_pixels = max_frame_pixels.max(frame_pixels);
            // Also verify nested VP8/VP8L frame chunks inside the ANMF payload (past 16-byte header).
            let mut sub = 16usize;
            while sub + 8 <= payload.len() {
                let sub_cc = &payload[sub..sub + 4];
                let sub_len = u32::from_le_bytes(payload[sub + 4..sub + 8].try_into().ok()?) as usize;
                let sub_end = sub.checked_add(8)?.checked_add(sub_len)?;
                let sub_payload = payload.get(sub + 8..sub_end)?;
                let px = webp_bitstream_pixels(sub_cc, sub_payload)?;
                max_frame_pixels = max_frame_pixels.max(px);
                sub = sub_end.checked_add(sub_len & 1)?;
            }
        } else if matches!(fourcc, b"VP8 " | b"VP8L") {
            let px = webp_bitstream_pixels(fourcc, payload)?;
            max_frame_pixels = max_frame_pixels.max(px);
        }
        at = payload_end.checked_add(len & 1)?;
    }
    Some((frames.max(1), max_frame_pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gif(width: u16, height: u16, frames: usize) -> Vec<u8> {
        let mut g = b"GIF89a".to_vec();
        g.extend_from_slice(&width.to_le_bytes());
        g.extend_from_slice(&height.to_le_bytes());
        g.extend_from_slice(&[0x80, 0, 0]);
        g.extend_from_slice(&[0; 6]);
        g.extend_from_slice(&[0x21, 0xF9, 4, 0, 1, 0, 0, 0]);
        for _ in 0..frames {
            g.push(0x2C);
            g.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0, 0]);
            g.extend_from_slice(&[2, 2, 0x4C, 0x01, 0]);
        }
        g.push(0x3B);
        g
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut p = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        p.extend_from_slice(&width.to_be_bytes());
        p.extend_from_slice(&height.to_be_bytes());
        p.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        p
    }

    /// Security review finding 1: an SVG can point at a network share, and Windows
    /// then sends the user's login there. SVG is never drawn, whatever the sender says.
    #[test]
    fn svg_is_never_drawn() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="\\host\share\x.png"/></svg>"#;
        assert_eq!(drawable(svg), None);
        assert_eq!(drawable(&png(20, 20)), Some("image/png"));
    }

    /// Security review finding 6: a GIF with a big canvas and many frames used up
    /// all memory once decoded, and the app crashed on opening the mail.
    #[test]
    fn pictures_too_big_to_decode_are_not_drawn() {
        assert_eq!(gif_frame_stats(&gif(10, 10, 3)).map(|(frames, _)| frames), Some(3));
        assert_eq!(drawable(&gif(10, 10, 3)), Some("image/gif"));
        assert_eq!(drawable(&gif(3000, 3000, 200)), None, "200 frames of 36 MB each");
        assert_eq!(drawable(&gif(100, 100, 1_001)), None, "too many frames");
        assert_eq!(drawable(&gif(3000, 3000, 5)), Some("image/gif"));
        assert_eq!(drawable(&png(5_000, 5_000)), Some("image/png"));
        assert_eq!(drawable(&png(5_001, 5_001)), None, "over 25 million pixels");
        assert_eq!(drawable(&png(0, 10)), None);
        let mut broken = gif(10, 10, 2);
        broken.truncate(30);
        assert_eq!(drawable(&broken), None, "a block that runs off the end");
    }

    #[test]
    fn moving_webp_counts_its_frames() {
        let mut w = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        w.extend_from_slice(&10u32.to_le_bytes());
        w.extend_from_slice(&[0x02, 0, 0, 0]);
        w.extend_from_slice(&[0xB7, 0x0B, 0]);
        w.extend_from_slice(&[0xB7, 0x0B, 0]);
        for _ in 0..30 {
            w.extend_from_slice(b"ANMF");
            w.extend_from_slice(&16u32.to_le_bytes());
            w.extend_from_slice(&[0; 16]);
        }
        assert_eq!(webp_frame_stats(&w).map(|(frames, _)| frames), Some(30));
        assert_eq!(drawable(&w), None, "30 frames of 3000x3000");

        let mut truncated = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        truncated.extend_from_slice(&10u32.to_le_bytes());
        truncated.extend_from_slice(&[0x02, 0, 0, 0, 9, 0, 0, 9, 0, 0]);
        truncated.extend_from_slice(b"ANMF");
        truncated.extend_from_slice(&1u32.to_le_bytes());
        truncated.extend_from_slice(&[0, 0]);
        assert_eq!(webp_frame_stats(&truncated), None, "truncated ANMF must fail");
    }

    #[test]
    fn oversized_webp_bitstream_under_small_vp8x_is_rejected() {
        let vp8x_small = || {
            let mut w = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
            w.extend_from_slice(&10u32.to_le_bytes());
            w.extend_from_slice(&[0, 0, 0, 0, 9, 0, 0, 9, 0, 0]); // 10x10 canvas
            w
        };
        // Top-level VP8 keyframe claiming 6000x6000 under a 10x10 VP8X canvas.
        let mut vp8 = vp8x_small();
        vp8.extend_from_slice(b"VP8 ");
        vp8.extend_from_slice(&10u32.to_le_bytes());
        vp8.extend_from_slice(&[0x00, 0x00, 0x00, 0x9D, 0x01, 0x2A]);
        vp8.extend_from_slice(&6000u16.to_le_bytes());
        vp8.extend_from_slice(&6000u16.to_le_bytes());
        assert_eq!(drawable(&vp8), None);

        // Nested VP8L inside ANMF claiming 6000x6000 under 10x10 VP8X and 10x10 ANMF header.
        let vp8l_bits = 5999u32 | (5999u32 << 14);
        let mut anmf = vec![0u8; 16];
        anmf[6..9].copy_from_slice(&[9, 0, 0]);
        anmf[9..12].copy_from_slice(&[9, 0, 0]);
        anmf.extend_from_slice(b"VP8L");
        anmf.extend_from_slice(&6u32.to_le_bytes());
        anmf.push(0x2F);
        anmf.extend_from_slice(&vp8l_bits.to_le_bytes());
        anmf.push(0);
        let mut nested = vp8x_small();
        nested.extend_from_slice(b"ANMF");
        nested.extend_from_slice(&(anmf.len() as u32).to_le_bytes());
        nested.extend_from_slice(&anmf);
        assert_eq!(drawable(&nested), None);
    }

    #[test]
    fn ico_and_oversized_gif_subframes_are_rejected() {
        // Minimal 1-entry 16x16 ICO header (could wrap an oversized embedded PNG).
        let mut ico = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 22, 0, 0, 0];
        ico.extend_from_slice(&png(6000, 6000));
        assert_eq!(drawable(&ico), None, "ICO container must not pass drawable");

        // GIF with tiny 10x10 logical screen but a 6000x6000 image descriptor sub-frame.
        let mut bomb = b"GIF89a".to_vec();
        bomb.extend_from_slice(&10u16.to_le_bytes());
        bomb.extend_from_slice(&10u16.to_le_bytes());
        bomb.extend_from_slice(&[0x00, 0, 0]);
        bomb.push(0x2C);
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&6000u16.to_le_bytes());
        bomb.extend_from_slice(&6000u16.to_le_bytes());
        bomb.push(0);
        bomb.extend_from_slice(&[2, 2, 0x4C, 0x01, 0, 0x3B]);
        assert_eq!(drawable(&bomb), None, "oversized GIF sub-frame must be rejected");
    }
}

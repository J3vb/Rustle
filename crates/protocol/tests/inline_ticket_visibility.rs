//! Inline ticket pictures can replace readable text only when they can be shown.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustle_protocol::mime::{open_mail, parse_body};
use rustle_protocol::original::{picture_address, print_page};

const CID: &str = "cid:ticket@example";
const GATE: &str = "Board at gate 12";

// GIF89a with one complete 800 × 600 frame of solid pixels.
const FULL_FRAME_GIF: &str = "R0lGODlhIANYAoAAAAAAAP///ywAAAAAIANYAgAC/4SPqcvtD6OctNqLs968+w+G4kiW5omm6sq27gvH8kzX9o3n+s73/g8MCo\
    fEovGITCqXzKbzCY1Kp9Sq9YrNarfcrvcLDovH5LL5jE6r1+y2+w2Py+f0uv2Oz+v3/L7/DxgoOEhYaHiImKi4yNjo+AgZKTlJ\
    WWl5iZmpucnZ6fkJGio6SlpqeoqaqrrK2ur6ChsrO0tba3uLm6u7y9vr+wscLDxMXGx8jJysvMzc7PwMHS09TV1tfY2drb3N3e\
    39DR4uPk5ebn6Onq6+zt7u/g4fLz9PX29/j5+vv8/f7/8PMKDAgQQLGjyIMKHChQwbOnwIMaLEiRQrWryIMaPGjf8cO3r8CDKk\
    yJEkS5o8iTKlypUsW7p8CTOmzJk0a9q8iTOnzp08e/r8CTSo0KFEixo9ijSp0qVMmzp9CjWq1KlUq1q9ijWr1q1cu3r9Cjas2L\
    Fky5o9izat2rVs27p9Czeu3Ll069q9izev3r18+/r9Cziw4MGECxs+jDix4sWMGzt+DDmy5MmUK1u+jDmz5s2cO3v+DDq06NGk\
    S5s+jTq16tWsW7t+DTu27Nm0a9u+jTu37t28e/v+DTy48OHEixs/jjy58uXMmzt/Dj269OnUq1u/jj279u3cu3v/Dj68+PHky5\
    s/jz69+vXs27t/Dz++/Pn069u/jz+//v38+/v//w9ggAIOSGCBBh6IYIIKLshggw4+CGGEEk5IYYUWXohhhhpuyGGHHn4IYogi\
    jkhiiSaeiGKKKq7IYosuvghjjDLOSGONNt6IY4467shjjz7+CGSQQg5JZJFGHolkkkouyWSTTj4JZZRSTklllVZeiWWWWm7JZZ\
    defglmmGKOSWaZZp6JZppqrslmm26+CWeccs5JZ5123olnnnruyWeffv4JaKCCDkpooYYeimiiii7KaKOOPgpppJJOSmmlll6K\
    aaaabsppp55+Cmqooo5Kaqmmnopqqqquymqrrr4Ka6yyzkprrbbeimuuuu7Ka6++/gpssMIOS2yxxh6LbLLK/y7LbLPOPgtttN\
    JOS2211l6Lbbbabsttt95+C2644o5Lbrnmnotuuuquy2677r4Lb7zyzktvvfbei2+++u7Lb7/+/gtwwAIPTHDBBh+McMIKL8xw\
    ww4/DHHEEk9MccUWX4xxxhpvzHHHHn8Mcsgij0xyySafjHLKKq/McssuvwxzzDLPTHPNNt+Mc84678xzzz7/DHTQQg9NdNFGH4\
    100kovzXTTTj8NddRST0111VZfjXXWWm/Ndddefw122GKPTXbZZp+Ndtpqr812226/DXfccs9Nd91234133nrvzXfffv8NeOCC\
    D0544YYfjnjiii/OeOOOPw555JJPTnnlllRfjnnmmm/Oeeeefw566KKPTnrppp+Oeuqqr856666/Dnvsss9Oe+2234577rrvzn\
    vvvv8OfPDCD0988cYfj3zyyi/PfPPOPw999NJPT3311l9vUgEAOw==";

fn gif(frames: usize) -> Vec<u8> {
    let source = STANDARD.decode(FULL_FRAME_GIF).expect("valid base64 GIF fixture");
    // The logical screen and two-color palette occupy the first 19 bytes.
    // Repeat the independent image block and keep a single final GIF trailer.
    let mut gif = source[..19].to_vec();
    for _ in 0..frames {
        gif.extend_from_slice(&source[19..source.len() - 1]);
    }
    gif.push(0x3b);
    gif
}

fn alternative(plain: &str, html: &str, bytes: &[u8]) -> String {
    let mut raw = format!(
        "Content-Type: multipart/alternative; boundary=X\r\n\r\n\
         --X\r\nContent-Type: text/plain\r\n\r\n{plain}\r\n\
         --X\r\nContent-Type: multipart/related; boundary=R\r\n\r\n\
         --R\r\nContent-Type: text/html\r\n\r\n{html}\r\n\
         --R\r\nContent-Type: image/gif\r\nContent-ID: <ticket@example>\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n"
    );
    let encoded = STANDARD.encode(bytes);
    for line in encoded.as_bytes().chunks(76) {
        raw.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        raw.push_str("\r\n");
    }
    raw.push_str("--R--\r\n--X--\r\n");
    raw
}

#[test]
fn an_unreadable_cid_displays_the_only_code_on_screen_and_paper() {
    let html = format!("<img src='{CID}' alt='Code 4832'>");
    let good = open_mail(alternative("---", &html, &gif(1)).as_bytes(), 0);
    let good_page = good.original.expect("the valid image keeps HTML available");
    let good_print = print_page("Ticket", &[], Some(&good_page.html), &good.body.text);
    for html in [&good_page.html, &good_print] {
        assert!(html.contains(&picture_address(CID)) && !html.contains(">Code 4832<"), "{html}");
    }

    let raw = alternative("---", &html, b"abc");
    let broken = open_mail(raw.as_bytes(), 0);
    assert_eq!(parse_body(raw.as_bytes()), broken.body);
    assert!(broken.body.lines.iter().filter_map(|line| line.image.as_ref()).any(|image| image.alt == "Code 4832"));
    let page = broken.original.expect("the HTML carries the only readable code");
    let print = print_page("Ticket", &[], Some(&page.html), &broken.body.text);
    for html in [&page.html, &print] {
        assert!(html.contains(">Code 4832<") && !html.contains(&picture_address(CID)), "{html}");
    }
}

#[test]
fn a_complete_animation_over_the_decoded_budget_keeps_the_gate_text() {
    let html = format!("<img src='{CID}'>");
    let good = open_mail(alternative(GATE, &html, &gif(139)).as_bytes(), 0);
    let good_page = good.original.expect("the valid image keeps HTML available");
    assert!(good_page.html.contains(&picture_address(CID)));
    assert!(!good.body.text.contains(GATE));

    let animation = gif(150);
    assert!(animation.len() < 16 * 1024 * 1024);
    let raw = alternative(GATE, &html, &animation);
    let oversized = open_mail(raw.as_bytes(), 0);
    assert_eq!(parse_body(raw.as_bytes()), oversized.body);
    assert_eq!(oversized.body.text, GATE);
    let page = oversized.original.as_ref().map(|page| page.html.as_str());
    let print = print_page("Ticket", &[], page, &oversized.body.text);
    assert!(print.contains(GATE) && !print.contains(&picture_address(CID)), "{print}");
}

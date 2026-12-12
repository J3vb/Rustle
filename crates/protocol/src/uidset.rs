//! IMAP UID sets like `1:5,7,10:12`.

/// Compress UIDs into IMAP sequence-set syntax. Input need not be sorted.
pub fn format(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    out
}

/// Split UIDs into batches so a single command line stays a sane length.
pub fn chunks(uids: &[u32], size: usize) -> impl Iterator<Item = &[u32]> {
    uids.chunks(size.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_ranges_and_singles() {
        assert_eq!(format(&[1, 2, 3, 5, 7, 8]), "1:3,5,7:8");
        assert_eq!(format(&[9]), "9");
        assert_eq!(format(&[]), "");
    }

    #[test]
    fn sorts_and_dedups() {
        assert_eq!(format(&[3, 1, 2, 2]), "1:3");
    }

    #[test]
    fn chunking() {
        let uids: Vec<u32> = (1..=5).collect();
        let c: Vec<_> = chunks(&uids, 2).collect();
        assert_eq!(c, vec![&[1, 2][..], &[3, 4][..], &[5][..]]);
    }
}

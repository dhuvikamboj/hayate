//! Cuts an Annex-B H.264 byte stream into access units. ffmpeg is told to insert an access-unit delimiter (NAL 9) in
//! front of every frame, so a frame is everything from one delimiter up to the next.

/// Offset of the start code of the next delimiter after `from`, including a leading zero of a 4-byte start code.
fn next_aud(b: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 3 < b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 && b[i + 3] & 0x1f == 9 {
            return Some(if i > from && b[i - 1] == 0 { i - 1 } else { i });
        }
        i += 1;
    }
    None
}

/// Removes every complete access unit from the front of `buf` and returns them (the last, still growing one stays).
pub fn take_complete(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    // The first delimiter starts the stream; anything before it is noise.
    let Some(first) = next_aud(buf, 0) else { return out };
    buf.drain(..first);
    while let Some(next) = next_aud(buf, 4) {
        out.push(buf.drain(..next).collect());
    }
    out
}

/// Does this access unit hold an IDR slice (NAL 5)?
pub fn is_key(au: &[u8]) -> bool {
    au.windows(4).any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && w[3] & 0x1f == 5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_at_delimiters_and_finds_keyframes() {
        let a = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x65, 9]; // AUD, SPS, IDR
        let b = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x41, 5]; // AUD, P slice
        let mut buf: Vec<u8> = [&[7u8, 7][..], &a, &b, &[0, 0, 0, 1, 0x09, 0xf0, 0, 0]].concat();
        let aus = take_complete(&mut buf);
        assert_eq!(aus.len(), 2);
        assert_eq!(aus[0], a);
        assert!(is_key(&aus[0]));
        assert_eq!(aus[1], b);
        assert!(!is_key(&aus[1]));
        assert_eq!(buf, [0, 0, 0, 1, 0x09, 0xf0, 0, 0]); // the next frame is still arriving
    }
}

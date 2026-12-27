//! What an image file says about itself before it is decoded.

/// Whether a PNG or JPEG stores no colour, read from its header alone.
pub fn is_grayscale(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        // IHDR's colour type: 0 is gray and 4 is gray with alpha.
        return matches!(bytes.get(25), Some(0 | 4));
    }
    // JPEG: step over the segments to the frame header (SOF).
    let mut rest = match bytes.strip_prefix(&[0xff, 0xd8]) {
        Some(rest) => rest,
        None => return false,
    };
    while let [0xff, marker, high, low, ..] = *rest {
        if marker == 0xff {
            // A fill byte before the marker.
            rest = &rest[1..];
            continue;
        }
        // C4, C8 and CC are not frame headers.
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            // Length (2), precision (1), size (4), then the component count.
            return rest.get(9) == Some(&1);
        }
        let length = usize::from(u16::from_be_bytes([high, low]));
        rest = rest.get(2 + length..).unwrap_or_default();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::is_grayscale;

    #[test]
    fn grayscale_is_read_from_the_header() {
        let png = |colour: u8| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08".to_vec();
            bytes.push(colour);
            bytes
        };
        assert!(is_grayscale(&png(0)) && is_grayscale(&png(4)));
        assert!(!is_grayscale(&png(2)) && !is_grayscale(&png(3)) && !is_grayscale(&png(6)));
        let jpeg = |components: u8| {
            let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xc4, 0, 3, 9];
            bytes.extend([0xff, 0xff, 0xc2, 0, 11, 8, 0, 1, 0, 1, components]);
            bytes
        };
        assert!(is_grayscale(&jpeg(1)));
        assert!(!is_grayscale(&jpeg(3)));
        for broken in [&b""[..], b"\xff\xd8", b"\xff\xd8\xff\xe0\0\0", b"GIF89a"] {
            assert!(!is_grayscale(broken));
        }
    }
}

//! Minimal padded standard base64 (RFC 4648). The opencoder control plane
//! rejects unpadded payloads and the workspace has no base64 dependency.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Padded standard base64: `f` → `Zg==`, `fo` → `Zm8=`, `foo` → `Zm9v`.
pub(crate) fn encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Inverse of [`encode`]. ASCII whitespace is ignored, padding ends the
/// payload; any other character outside the alphabet yields `None`.
pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
    let (mut acc, mut pending, mut out) = (0u32, 0u32, Vec::new());
    for byte in text.bytes().filter(|b| !b.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        acc = (acc << 6) | ALPHABET.iter().position(|c| *c == byte)? as u32;
        pending += 6;
        if pending >= 8 {
            pending -= 8;
            out.push((acc >> pending) as u8);
            // Keep only the bits not yet emitted so `acc` never grows past u32.
            acc &= (1u32 << pending) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foob"), "Zm9vYg==");
        assert_eq!(encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(decode("Zg==").as_deref(), Some(b"f".as_slice()));
        assert_eq!(decode("Zm8=").as_deref(), Some(b"fo".as_slice()));
        assert_eq!(decode("Zm9v").as_deref(), Some(b"foo".as_slice()));
    }

    #[test]
    fn roundtrips_utf8_text_of_every_length() {
        let text = "# 仓库理解\n\n术语「调用链」— call chain, émoji 🦀, done.\n";
        let bytes = text.as_bytes();
        for len in 0..=bytes.len() {
            let slice = &bytes[..len];
            let encoded = encode(slice);
            assert!(encoded.len().is_multiple_of(4), "{encoded}");
            assert_eq!(decode(&encoded).as_deref(), Some(slice), "len {len}");
        }
    }

    #[test]
    fn decode_tolerates_whitespace_and_rejects_foreign_characters() {
        assert_eq!(decode("Zm9v\nZg==").as_deref(), Some(b"foof".as_slice()));
        assert_eq!(decode("Z?=="), None);
        assert_eq!(decode("Zm9v-_"), None);
        assert_eq!(decode(""), Some(Vec::new()));
    }
}

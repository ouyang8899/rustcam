//! Hexadecimal decoding.
//!
//! The platform validates user-supplied key material with these helpers and
//! the contract crate decodes keys with them, so the format rules live in one
//! place instead of being spelled out twice.

use thiserror::Error;

/// Hexadecimal decoding failure.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HexError {
    #[error("hex string has odd length")]
    OddLength,
    #[error("invalid hex character `{0}`")]
    InvalidChar(char),
    #[error("expected {expected} bytes, got {actual}")]
    WrongLength { expected: usize, actual: usize },
}

/// Decode a hexadecimal string; odd length or invalid characters are errors.
pub fn decode_hex(text: &str) -> Result<Vec<u8>, HexError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.len() % 2 != 0 {
        return Err(HexError::OddLength);
    }
    let bytes = trimmed.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

/// Decode into exactly 32 bytes; used for MAVLink 2 signing keys.
pub fn decode_exact_32(text: &str) -> Result<[u8; 32], HexError> {
    let bytes = decode_hex(text)?;
    if bytes.len() != 32 {
        return Err(HexError::WrongLength {
            expected: 32,
            actual: bytes.len(),
        });
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

fn hex_val(c: u8) -> Result<u8, HexError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(HexError::InvalidChar(c as char)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_decodes_to_empty_bytes() {
        assert_eq!(decode_hex("").unwrap(), Vec::<u8>::new());
        assert_eq!(decode_hex("   ").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn decodes_lowercase_and_uppercase() {
        assert_eq!(decode_hex("00ff10").unwrap(), vec![0x00, 0xff, 0x10]);
        assert_eq!(decode_hex("00FF10").unwrap(), vec![0x00, 0xff, 0x10]);
    }

    #[test]
    fn odd_length_is_rejected() {
        assert_eq!(decode_hex("abc").unwrap_err(), HexError::OddLength);
    }

    #[test]
    fn invalid_char_is_rejected() {
        assert_eq!(
            decode_hex("zz").unwrap_err(),
            HexError::InvalidChar('z')
        );
    }

    #[test]
    fn exact_32_accepts_a_full_key() {
        let key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let decoded = decode_exact_32(key).unwrap();
        assert_eq!(decoded.len(), 32);
        assert_eq!(decoded[0], 0x00);
        assert_eq!(decoded[31], 0xff);
    }

    #[test]
    fn exact_32_rejects_short_and_long_input() {
        assert_eq!(
            decode_exact_32("0011").unwrap_err(),
            HexError::WrongLength {
                expected: 32,
                actual: 2
            }
        );
        let long = "00".repeat(33);
        assert!(matches!(
            decode_exact_32(&long).unwrap_err(),
            HexError::WrongLength { .. }
        ));
    }
}

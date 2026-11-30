use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};

const PREFIX: &str = "v1:";
const KEY_LEN: usize = 32;

#[derive(Clone)]
pub struct SecretBox {
    key: LessSafeKey,
}

impl SecretBox {
    /// Builds a cipher from a 32-byte hex master key.
    pub fn from_hex(hex: &str) -> anyhow::Result<Self> {
        let raw = hex_decode(hex.trim())?;
        if raw.len() != KEY_LEN {
            anyhow::bail!("vision token master key must be {KEY_LEN} bytes");
        }
        let unbound = UnboundKey::new(&AES_256_GCM, &raw)
            .map_err(|e| anyhow::anyhow!("invalid master key: {e}"))?;
        Ok(SecretBox {
            key: LessSafeKey::new(unbound),
        })
    }

    /// Encrypts a token as `v1:<hex(nonce||ciphertext+tag)>`; empty input stays empty.
    pub fn seal(&self, plaintext: &str) -> anyhow::Result<String> {
        if plaintext.is_empty() {
            return Ok(String::new());
        }
        let nonce = nonce_bytes();
        let mut in_out = plaintext.as_bytes().to_vec();
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut in_out,
            )
            .map_err(|_| anyhow::anyhow!("seal failed"))?;
        let mut blob = nonce.to_vec();
        blob.extend_from_slice(&in_out);
        Ok(format!("{PREFIX}{}", hex_encode(&blob)))
    }

    /// Decrypts a `v1:` value; values without the prefix are treated as legacy plaintext.
    pub fn open(&self, sealed: &str) -> anyhow::Result<String> {
        if sealed.is_empty() {
            return Ok(String::new());
        }
        let Some(body) = sealed.strip_prefix(PREFIX) else {
            return Ok(sealed.to_string());
        };
        let blob = hex_decode(body)?;
        if blob.len() <= NONCE_LEN {
            anyhow::bail!("sealed token too short");
        }
        let (nonce, ciphertext) = blob.split_at(NONCE_LEN);
        let mut in_out = ciphertext.to_vec();
        let plaintext = self
            .key
            .open_in_place(
                Nonce::assume_unique_for_key(
                    nonce.try_into().map_err(|_| anyhow::anyhow!("bad nonce"))?,
                ),
                Aad::empty(),
                &mut in_out,
            )
            .map_err(|_| anyhow::anyhow!("open failed (wrong master key?)"))?;
        Ok(String::from_utf8(plaintext.to_vec())?)
    }
}

fn nonce_bytes() -> [u8; NONCE_LEN] {
    let mut buf = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut buf)
        .expect("system rng must be available");
    buf
}

fn hex_decode(s: &str) -> anyhow::Result<Vec<u8>> {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    anyhow::ensure!(
        cleaned.len().is_multiple_of(2),
        "hex string must have even length"
    );
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.as_bytes().chunks(2) {
        let hi = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| anyhow::anyhow!("invalid hex"))?;
        let lo = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| anyhow::anyhow!("invalid hex"))?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn seal_and_open_round_trip() {
        let sb = SecretBox::from_hex(MASTER).unwrap();
        let sealed = sb.seal("task-secret").unwrap();
        assert!(sealed.starts_with("v1:"));
        assert!(!sealed.contains("task-secret"));
        assert_eq!(sb.open(&sealed).unwrap(), "task-secret");
    }

    #[test]
    fn empty_and_legacy_values() {
        let sb = SecretBox::from_hex(MASTER).unwrap();
        assert_eq!(sb.seal("").unwrap(), "");
        assert_eq!(sb.open("").unwrap(), "");
        assert_eq!(sb.open("legacy").unwrap(), "legacy");
    }

    #[test]
    fn wrong_master_key_fails() {
        let sealed = SecretBox::from_hex(MASTER).unwrap().seal("secret").unwrap();
        let other = SecretBox::from_hex(&"ff".repeat(32)).unwrap();
        assert!(other.open(&sealed).is_err());
        assert!(SecretBox::from_hex("0011").is_err());
    }
}

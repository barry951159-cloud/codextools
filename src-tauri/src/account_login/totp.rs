use data_encoding::{BASE32, BASE32_NOPAD};
use ring::hmac;

#[derive(Clone)]
pub(super) struct Authenticator(hmac::Key);

impl Authenticator {
    pub(super) fn from_base32(secret: &str) -> Result<Self, String> {
        let normalized: Vec<u8> = secret
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .map(|byte| byte.to_ascii_uppercase())
            .collect();
        let encoding = if normalized.ends_with(b"=") {
            BASE32
        } else {
            BASE32_NOPAD
        };
        let key = encoding
            .decode(&normalized)
            .ok()
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| "请输入有效的 Base32 格式 2FA 密钥".to_string())?;
        Ok(Self(hmac::Key::new(
            hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            &key,
        )))
    }

    pub(super) fn code_at(&self, unix_seconds: u64) -> String {
        let counter = (unix_seconds / 30).to_be_bytes();
        let tag = hmac::sign(&self.0, &counter);
        let digest = tag.as_ref();
        let offset = (digest[19] & 0x0f) as usize;
        let bytes = digest[offset..offset + 4].try_into().unwrap();
        let value = u32::from_be_bytes(bytes) & 0x7fff_ffff;
        format!("{:06}", value % 1_000_000)
    }
}

#[cfg(test)]
mod tests {
    use super::Authenticator;

    const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn rfc6238_sha1_six_digits() {
        let auth = Authenticator::from_base32(SECRET).unwrap();
        for (seconds, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(auth.code_at(seconds), code);
        }
    }

    #[test]
    fn changes_on_thirty_second_boundary() {
        let auth = Authenticator::from_base32(SECRET).unwrap();
        assert_eq!(auth.code_at(30), auth.code_at(59));
        assert_eq!(auth.code_at(60), "359152");
    }

    #[test]
    fn accepts_grouped_lowercase_and_optional_padding() {
        let padded = Authenticator::from_base32(" mzxw 6=== ").unwrap();
        let plain = Authenticator::from_base32("MZXW6").unwrap();
        assert_eq!(padded.code_at(59), plain.code_at(59));
    }

    #[test]
    fn invalid_key_is_not_echoed() {
        for input in ["", "  ", "bad-key!", "MZX=6"] {
            let error = Authenticator::from_base32(input).err().unwrap();
            assert_eq!(error, "请输入有效的 Base32 格式 2FA 密钥");
        }
    }
}

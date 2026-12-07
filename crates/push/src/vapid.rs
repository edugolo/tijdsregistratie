//! The VAPID key pair that identifies this server to the push services.

use std::fmt;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use web_push_native::jwt_simple::algorithms::{ECDSAP256PublicKeyLike, ES256KeyPair};

/// Prefix of the key line in the key file.
const LINE_PREFIX: &str = "vapid:";
/// Length of the private scalar of a P-256 key.
const PRIVATE_LEN: usize = 32;

/// Why a key file cannot be used. Never carries the content of the file.
#[derive(Debug, thiserror::Error)]
pub enum VapidError {
    #[error("cannot read the VAPID key file")]
    Unreadable,
    #[error("the VAPID key file has no key line")]
    Empty,
    #[error("the VAPID key file line has the wrong form or key size")]
    Format,
}

/// A P-256 key pair. The key file holds one line `vapid:<base64url of the 32 byte private key>`;
/// empty lines and lines starting with `#` are ignored, like in the other key files.
pub struct VapidKey {
    pair: ES256KeyPair,
}

impl VapidKey {
    /// A new random key.
    pub fn generate() -> Self {
        Self {
            pair: ES256KeyPair::generate(),
        }
    }

    pub fn parse(text: &str) -> Result<Self, VapidError> {
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .ok_or(VapidError::Empty)?;
        let encoded = line.strip_prefix(LINE_PREFIX).ok_or(VapidError::Format)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded.trim())
            .map_err(|_| VapidError::Format)?;
        if bytes.len() != PRIVATE_LEN {
            return Err(VapidError::Format);
        }
        let pair = ES256KeyPair::from_bytes(&bytes).map_err(|_| VapidError::Format)?;
        Ok(Self { pair })
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, VapidError> {
        let text = std::fs::read_to_string(path).map_err(|_| VapidError::Unreadable)?;
        Self::parse(&text)
    }

    /// The line for the key file. This is the secret: print it only to be redirected to a file.
    pub fn to_line(&self) -> String {
        format!(
            "{LINE_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(self.pair.to_bytes())
        )
    }

    /// The public key as the browser wants it as `applicationServerKey`: the uncompressed point
    /// (65 bytes), base64url without padding.
    pub fn public_key(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair.public_key().public_key().to_bytes_uncompressed())
    }

    pub(crate) fn pair(&self) -> &ES256KeyPair {
        &self.pair
    }
}

impl fmt::Debug for VapidKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VapidKey").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_key_round_trips_through_its_line() {
        let key = VapidKey::generate();
        let again = VapidKey::parse(&key.to_line()).unwrap();
        assert_eq!(key.public_key(), again.public_key());
        // An uncompressed P-256 point is 65 bytes: 87 characters of base64url.
        assert_eq!(key.public_key().len(), 87);
    }

    #[test]
    fn comments_and_empty_lines_are_skipped() {
        let key = VapidKey::generate();
        let text = format!("# the key\n\n  {}  \n", key.to_line());
        assert_eq!(
            VapidKey::parse(&text).unwrap().public_key(),
            key.public_key()
        );
    }

    #[test]
    fn bad_files_are_refused_without_echoing_them() {
        assert!(matches!(VapidKey::parse(""), Err(VapidError::Empty)));
        assert!(matches!(
            VapidKey::parse("# only\n"),
            Err(VapidError::Empty)
        ));
        for bad in ["v1:abcd", "vapid:not base64!", "vapid:AAAA", "vapid:"] {
            let err = VapidKey::parse(bad).unwrap_err();
            assert!(matches!(err, VapidError::Format), "{bad}");
            assert!(!format!("{err} {err:?}").contains(bad));
        }
    }

    #[test]
    fn debug_shows_no_key_material() {
        let key = VapidKey::generate();
        let shown = format!("{key:?}");
        assert!(!shown.contains(&key.to_line()) && !shown.contains(&key.public_key()));
    }
}

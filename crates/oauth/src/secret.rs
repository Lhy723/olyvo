use std::fmt;

use zeroize::Zeroizing;

/// A bearer credential that redacts itself in `Debug`/`Display`, cannot be
/// cloned or serialized, and zeroizes its buffer on drop.
///
/// This type deliberately duplicates the credential crate's boundary type:
/// `olyvo-oauth` must stay independent of the Keychain implementation so the
/// protocol layer can be tested with no credential storage at all.
pub struct SecretString {
    value: Zeroizing<String>,
}

impl SecretString {
    pub fn new(value: String) -> Self {
        Self {
            value: Zeroizing::new(value),
        }
    }

    pub fn from_static(value: &str) -> Self {
        Self::new(value.to_owned())
    }

    /// The only way to read the secret. Call it at the boundary that needs it:
    /// an HTTP form field, a request header, or the caller's storage write.
    pub fn expose(&self) -> &str {
        self.value.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn len(&self) -> usize {
        self.value.len()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-access-token-4c1d";

    #[test]
    fn debug_and_display_redact_the_value() {
        let secret = SecretString::from_static(SENTINEL);
        assert_eq!(format!("{secret:?}"), "<redacted>");
        assert_eq!(format!("{secret}"), "<redacted>");
        assert!(!format!("{secret:?}").contains(SENTINEL));
    }

    #[test]
    fn expose_returns_the_value_at_the_boundary() {
        let secret = SecretString::from_static(SENTINEL);
        assert_eq!(secret.expose(), SENTINEL);
        assert_eq!(secret.len(), SENTINEL.len());
        assert!(!secret.is_empty());
    }

    #[test]
    fn empty_secret_is_reported() {
        assert!(SecretString::new(String::new()).is_empty());
    }
}

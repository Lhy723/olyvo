use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use crate::{OAuthError, SecretString, entropy};

/// RFC 7636 verifier bounds.
const MIN_VERIFIER_LEN: usize = 43;
const MAX_VERIFIER_LEN: usize = 128;
const VERIFIER_BYTES: usize = 32;

/// A PKCE `code_verifier` for one authorization attempt.
///
/// The value is secret for the lifetime of the flow: it is what binds the
/// authorization code to this process.
pub struct PkceVerifier {
    value: SecretString,
}

impl PkceVerifier {
    /// 32 random bytes encoded as 43 base64url characters, inside RFC 7636's
    /// 43–128 character window.
    pub fn generate() -> Result<Self, OAuthError> {
        let mut bytes = [0u8; VERIFIER_BYTES];
        entropy::fill(&mut bytes)?;
        Ok(Self {
            value: SecretString::new(URL_SAFE_NO_PAD.encode(bytes)),
        })
    }

    /// Rebuild a verifier from persisted state, validating RFC 7636 charset and
    /// length (`[A-Za-z0-9-._~]{43,128}`).
    pub fn from_verifier(value: &str) -> Result<Self, OAuthError> {
        if !(MIN_VERIFIER_LEN..=MAX_VERIFIER_LEN).contains(&value.len())
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        {
            return Err(OAuthError::InvalidTokenResponse("pkce verifier"));
        }
        Ok(Self {
            value: SecretString::from_static(value),
        })
    }

    /// `BASE64URL(SHA256(ASCII(code_verifier)))`, unpadded (RFC 7636 §4.2).
    pub fn challenge_s256(&self) -> String {
        s256_challenge(self.value.expose())
    }

    pub fn verifier(&self) -> &SecretString {
        &self.value
    }
}

/// The S256 challenge for an arbitrary verifier. Exposed for RFC 7636 test
/// vectors and for flows that persist the verifier elsewhere.
pub fn s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl std::fmt::Debug for PkceVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PkceVerifier(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-verifier-6a0e";

    #[test]
    fn rfc_7636_appendix_b_vector() {
        // RFC 7636 Appendix B: the exact verifier/challenge pair.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            s256_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let parsed = PkceVerifier::from_verifier(verifier).unwrap();
        assert_eq!(
            parsed.challenge_s256(),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_verifiers_match_rfc_bounds_and_charset() {
        let first = PkceVerifier::generate().unwrap();
        let second = PkceVerifier::generate().unwrap();
        let value = first.verifier().expose();
        assert_eq!(value.len(), 43);
        assert!(
            value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        );
        assert_ne!(first.challenge_s256(), second.challenge_s256());
        assert_eq!(first.challenge_s256().len(), 43);
        assert!(!first.challenge_s256().contains('='));
    }

    #[test]
    fn invalid_verifiers_are_rejected() {
        for bad in [
            "",
            "short",
            &"x".repeat(129),
            "bad verifier with spaces",
            "bad/verifier+chars-here-and-long-enough-to-pass-length-check-000",
        ] {
            assert!(
                PkceVerifier::from_verifier(bad).is_err(),
                "accepted {bad:?}"
            );
        }
        assert!(PkceVerifier::from_verifier(&"a".repeat(128)).is_ok());
    }

    #[test]
    fn verifier_is_redacted_in_debug() {
        let value = format!("{SENTINEL}-{}", "a".repeat(43));
        let verifier = PkceVerifier::from_verifier(&value).unwrap();
        assert!(!format!("{verifier:?}").contains(SENTINEL));
        assert!(!format!("{}", verifier.verifier()).contains(SENTINEL));
        assert!(format!("{verifier:?}").contains("<redacted>"));
    }
}

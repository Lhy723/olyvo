use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

use crate::{OAuthError, SecretString, entropy};

const STATE_BYTES: usize = 32;

/// A 256-bit `state` value that binds one authorization response to one
/// request (CSRF and loopback-hijack defense).
pub struct State {
    value: SecretString,
}

impl State {
    pub fn generate() -> Result<Self, OAuthError> {
        let mut bytes = [0u8; STATE_BYTES];
        entropy::fill(&mut bytes)?;
        Ok(Self {
            value: SecretString::new(URL_SAFE_NO_PAD.encode(bytes)),
        })
    }

    /// Rebuild a state value that was persisted for a flow. Only the generated
    /// 43-character base64url form is accepted.
    pub fn from_value(value: &str) -> Result<Self, OAuthError> {
        if value.len() != 43
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(OAuthError::MalformedCallback("state format"));
        }
        Ok(Self {
            value: SecretString::from_static(value),
        })
    }

    pub fn expose(&self) -> &str {
        self.value.expose()
    }

    /// Constant-time comparison; a mismatch never short-circuits on the first
    /// differing byte.
    pub fn matches(&self, candidate: &str) -> bool {
        constant_time_eq(self.value.expose().as_bytes(), candidate.as_bytes())
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("State(<redacted>)")
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in a.iter().zip(b) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_states_are_unique_and_url_safe() {
        let first = State::generate().unwrap();
        let second = State::generate().unwrap();
        assert_eq!(first.expose().len(), 43);
        assert_ne!(first.expose(), second.expose());
        assert!(first.matches(first.expose()));
        assert!(!first.matches(second.expose()));
    }

    #[test]
    fn comparison_handles_size_and_content_changes() {
        let state = State::generate().unwrap();
        assert!(!state.matches(""));
        assert!(!state.matches(&state.expose()[..42]));
        let mut changed = state.expose().to_owned();
        let last = changed.pop().unwrap();
        changed.push(if last == 'A' { 'B' } else { 'A' });
        assert!(!state.matches(&changed));
    }

    #[test]
    fn persisted_states_are_validated() {
        assert!(State::from_value(&"a".repeat(43)).is_ok());
        assert!(State::from_value("short").is_err());
        assert!(State::from_value(&"a".repeat(44)).is_err());
        assert!(State::from_value(&"a".repeat(42)).is_err());
        assert!(State::from_value(&format!("{}+", "a".repeat(42))).is_err());
    }

    #[test]
    fn debug_does_not_reveal_the_value() {
        let state = State::generate().unwrap();
        assert!(!format!("{state:?}").contains(state.expose()));
    }
}

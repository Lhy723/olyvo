use rand::{TryRng, rngs::SysRng};

use crate::OAuthError;

/// Fills `bytes` from the operating system CSPRNG.
pub(crate) fn fill(bytes: &mut [u8]) -> Result<(), OAuthError> {
    SysRng
        .try_fill_bytes(bytes)
        .map_err(|_| OAuthError::Entropy)
}

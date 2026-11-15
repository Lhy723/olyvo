use std::{
    fmt,
    time::{Duration, SystemTime},
};

use crate::{Provider, SecretString};

/// An access token and the metadata needed to decide when to refresh it.
///
/// The token itself is only reachable through [`AccessToken::token`], and the
/// type redacts it in `Debug`.
pub struct AccessToken {
    token: SecretString,
    token_type: String,
    expires_at: Option<SystemTime>,
    scope: Vec<String>,
}

impl AccessToken {
    pub(crate) fn new(
        token: SecretString,
        token_type: String,
        expires_at: Option<SystemTime>,
        scope: Vec<String>,
    ) -> Self {
        Self {
            token,
            token_type,
            expires_at,
            scope,
        }
    }

    pub fn token(&self) -> &SecretString {
        &self.token
    }

    pub fn token_type(&self) -> &str {
        &self.token_type
    }

    /// The absolute expiry, when the provider returned `expires_in`.
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.expires_at
    }

    /// Scopes reported by the token response. Empty when the provider omitted
    /// the field (a refresh may do this); callers keep their stored scope then.
    pub fn scope(&self) -> &[String] {
        &self.scope
    }

    /// True when the token is expired or will expire within `skew`. A token
    /// without an expiry is never reported as needing a refresh; the caller
    /// learns from a provider rejection instead.
    pub fn needs_refresh(&self, now: SystemTime, skew: Duration) -> bool {
        match self.expires_at {
            Some(expires_at) => now
                .checked_add(skew)
                .is_none_or(|refresh_at| expires_at <= refresh_at),
            None => false,
        }
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessToken")
            .field("token", &"<redacted>")
            .field("token_type", &self.token_type)
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish()
    }
}

/// A successful refresh whose rotated refresh token has not been handed to the
/// caller's storage yet.
///
/// The access token is released only by [`RefreshedTokenSet::commit`], after
/// the persistence closure ran. Microsoft's rotation is the reason: using a
/// new access token while silently dropping the new refresh token leaves the
/// account unable to refresh later.
#[must_use = "the new access token is only released by committing the refresh token"]
pub struct RefreshedTokenSet {
    provider: Provider,
    access_token: AccessToken,
    rotated_refresh_token: Option<SecretString>,
}

impl RefreshedTokenSet {
    pub(crate) fn new(
        provider: Provider,
        access_token: AccessToken,
        rotated_refresh_token: Option<SecretString>,
    ) -> Self {
        Self {
            provider,
            access_token,
            rotated_refresh_token,
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// `Some` only when the provider returned a new refresh token. `None` means
    /// the stored value stays valid (Google/Dropbox commonly omit it). For
    /// Microsoft `None` is unexpected: the old token remains the only one and
    /// the next refresh may fail.
    pub fn rotated_refresh_token(&self) -> Option<&SecretString> {
        self.rotated_refresh_token.as_ref()
    }

    pub fn expires_at(&self) -> Option<SystemTime> {
        self.access_token.expires_at()
    }

    pub fn scope(&self) -> &[String] {
        self.access_token.scope()
    }

    /// Runs `persist` with the rotated token (or `None` to keep the stored one)
    /// before releasing the access token.
    ///
    /// If persistence fails, the provider already rotated the token, so the
    /// caller still receives both the access token and the unpersisted refresh
    /// token in [`PersistFailure`]. It can continue the current operation while
    /// reporting that the credential could not be saved; it must not pretend
    /// the credential was stored.
    pub fn commit<E>(
        self,
        persist: impl FnOnce(Option<&SecretString>) -> Result<(), E>,
    ) -> Result<AccessToken, PersistFailure<E>> {
        let Self {
            access_token,
            rotated_refresh_token,
            ..
        } = self;
        match persist(rotated_refresh_token.as_ref()) {
            Ok(()) => Ok(access_token),
            Err(error) => Err(PersistFailure {
                error,
                access_token,
                rotated_refresh_token,
            }),
        }
    }
}

impl fmt::Debug for RefreshedTokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshedTokenSet")
            .field("provider", &self.provider)
            .field("access_token", &self.access_token)
            .field(
                "rotated_refresh_token",
                &self.rotated_refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// The result of an authorization-code exchange before the refresh token is
/// stored.
#[must_use = "the access token is only released by committing the refresh token"]
pub struct AuthorizationGrant {
    provider: Provider,
    access_token: AccessToken,
    refresh_token: Option<SecretString>,
}

impl AuthorizationGrant {
    pub(crate) fn new(
        provider: Provider,
        access_token: AccessToken,
        refresh_token: Option<SecretString>,
    ) -> Self {
        Self {
            provider,
            access_token,
            refresh_token,
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// Present for the three providers when offline access was requested
    /// (`access_type=offline`, `offline_access`, `token_access_type=offline`).
    /// A missing token means the account cannot be refreshed silently.
    pub fn refresh_token(&self) -> Option<&SecretString> {
        self.refresh_token.as_ref()
    }

    pub fn has_refresh_token(&self) -> bool {
        self.refresh_token.is_some()
    }

    pub fn expires_at(&self) -> Option<SystemTime> {
        self.access_token.expires_at()
    }

    pub fn scope(&self) -> &[String] {
        self.access_token.scope()
    }

    /// Stores the refresh token (if any) before releasing the access token.
    /// See [`RefreshedTokenSet::commit`] for the failure contract.
    pub fn commit<E>(
        self,
        persist: impl FnOnce(Option<&SecretString>) -> Result<(), E>,
    ) -> Result<AuthorizedSession, PersistFailure<E>> {
        let Self {
            access_token,
            refresh_token,
            ..
        } = self;
        let has_refresh_token = refresh_token.is_some();
        match persist(refresh_token.as_ref()) {
            Ok(()) => Ok(AuthorizedSession {
                access_token,
                has_refresh_token,
            }),
            Err(error) => Err(PersistFailure {
                error,
                access_token,
                rotated_refresh_token: refresh_token,
            }),
        }
    }
}

impl fmt::Debug for AuthorizationGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizationGrant")
            .field("provider", &self.provider)
            .field("access_token", &self.access_token)
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// An authorized account whose refresh token was handed to storage.
pub struct AuthorizedSession {
    access_token: AccessToken,
    has_refresh_token: bool,
}

impl AuthorizedSession {
    pub fn access_token(&self) -> &AccessToken {
        &self.access_token
    }

    /// False when the provider did not return a refresh token: the account
    /// works until the access token expires and then needs a new sign-in.
    pub fn has_refresh_token(&self) -> bool {
        self.has_refresh_token
    }
}

impl fmt::Debug for AuthorizedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizedSession")
            .field("access_token", &self.access_token)
            .field("has_refresh_token", &self.has_refresh_token)
            .finish()
    }
}

/// A refresh succeeded but the caller's storage rejected the rotated token.
#[derive(Debug)]
pub struct PersistFailure<E> {
    error: E,
    access_token: AccessToken,
    rotated_refresh_token: Option<SecretString>,
}

impl<E> PersistFailure<E> {
    pub fn error(&self) -> &E {
        &self.error
    }

    /// The unpersisted refresh token, so the caller can retry storage or keep
    /// it in memory for this session. Never log it.
    pub fn rotated_refresh_token(&self) -> Option<&SecretString> {
        self.rotated_refresh_token.as_ref()
    }

    pub fn into_parts(self) -> (AccessToken, Option<SecretString>, E) {
        (self.access_token, self.rotated_refresh_token, self.error)
    }
}

impl<E: fmt::Display> fmt::Display for PersistFailure<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the credential store rejected the refresh token: {}; the sign-in works for this \
             session but may need to be repeated after restart",
            self.error
        )
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PersistFailure<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        time::{Duration, SystemTime},
    };

    use super::*;

    const ACCESS_SENTINEL: &str = "sentinel-access-11a4";
    const REFRESH_SENTINEL: &str = "sentinel-refresh-55c2";

    fn access_token(expires_in: Option<u64>) -> AccessToken {
        AccessToken::new(
            SecretString::from_static(ACCESS_SENTINEL),
            "Bearer".to_owned(),
            expires_in.map(|seconds| SystemTime::now() + Duration::from_secs(seconds)),
            vec!["scope.one".to_owned()],
        )
    }

    #[test]
    fn access_token_debug_redacts_and_expiry_is_honest() {
        let token = access_token(Some(3600));
        assert!(!format!("{token:?}").contains(ACCESS_SENTINEL));
        assert!(format!("{token:?}").contains("scope.one"));
        let now = SystemTime::now();
        assert!(!token.needs_refresh(now, Duration::from_secs(600)));
        assert!(token.needs_refresh(now + Duration::from_secs(3600), Duration::from_secs(600)));

        let unknown = access_token(None);
        assert!(!unknown.needs_refresh(now, Duration::from_secs(600)));
    }

    #[test]
    fn refresh_commit_persists_before_releasing_the_access_token() {
        let observed = RefCell::new(None);
        let set = RefreshedTokenSet::new(
            Provider::OneDrive,
            access_token(Some(3600)),
            Some(SecretString::from_static(REFRESH_SENTINEL)),
        );
        let token = set
            .commit(|rotated| {
                *observed.borrow_mut() = rotated.map(|value| value.expose().to_owned());
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(observed.into_inner().as_deref(), Some(REFRESH_SENTINEL));
        assert_eq!(token.token().expose(), ACCESS_SENTINEL);
    }

    #[test]
    fn refresh_without_a_new_token_keeps_the_stored_value() {
        let observed = RefCell::new("unset".to_owned());
        let set = RefreshedTokenSet::new(Provider::Google, access_token(Some(3600)), None);
        assert!(set.rotated_refresh_token().is_none());
        let token = set
            .commit(|rotated| {
                *observed.borrow_mut() = rotated
                    .map(|value| value.expose().to_owned())
                    .unwrap_or_default();
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(observed.into_inner(), "");
        assert_eq!(token.token().expose(), ACCESS_SENTINEL);
    }

    #[test]
    fn a_storage_failure_still_returns_both_tokens() {
        let set = RefreshedTokenSet::new(
            Provider::OneDrive,
            access_token(Some(3600)),
            Some(SecretString::from_static(REFRESH_SENTINEL)),
        );
        let failure = set.commit(|_| Err("keychain locked")).unwrap_err();
        assert_eq!(failure.error(), &"keychain locked");
        assert_eq!(
            failure.rotated_refresh_token().unwrap().expose(),
            REFRESH_SENTINEL
        );
        assert!(!format!("{failure:?}").contains(ACCESS_SENTINEL));
        assert!(!format!("{failure:?}").contains(REFRESH_SENTINEL));
        assert!(format!("{failure}").contains("keychain locked"));
        let (token, rotated, error) = failure.into_parts();
        assert_eq!(token.token().expose(), ACCESS_SENTINEL);
        assert_eq!(rotated.unwrap().expose(), REFRESH_SENTINEL);
        assert_eq!(error, "keychain locked");
    }

    #[test]
    fn token_sets_redact_their_debug_output() {
        let set = RefreshedTokenSet::new(
            Provider::OneDrive,
            access_token(Some(3600)),
            Some(SecretString::from_static(REFRESH_SENTINEL)),
        );
        let rendered = format!("{set:?}");
        assert!(!rendered.contains(ACCESS_SENTINEL));
        assert!(!rendered.contains(REFRESH_SENTINEL));
        assert!(rendered.contains("<redacted>"));

        let grant = AuthorizationGrant::new(
            Provider::Google,
            access_token(Some(3600)),
            Some(SecretString::from_static(REFRESH_SENTINEL)),
        );
        let rendered = format!("{grant:?}");
        assert!(!rendered.contains(ACCESS_SENTINEL));
        assert!(!rendered.contains(REFRESH_SENTINEL));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn authorization_grant_commit_reports_offline_access() {
        let grant = AuthorizationGrant::new(
            Provider::Dropbox,
            access_token(Some(14_400)),
            Some(SecretString::from_static(REFRESH_SENTINEL)),
        );
        let session = grant
            .commit(|refresh| {
                assert_eq!(refresh.map(SecretString::expose), Some(REFRESH_SENTINEL));
                Ok::<(), ()>(())
            })
            .unwrap();
        assert!(session.has_refresh_token());
        assert!(!format!("{session:?}").contains(ACCESS_SENTINEL));

        let without = AuthorizationGrant::new(Provider::Dropbox, access_token(None), None);
        let session = without.commit(|refresh| {
            assert!(refresh.is_none());
            Ok::<(), ()>(())
        });
        assert!(!session.unwrap().has_refresh_token());
    }
}

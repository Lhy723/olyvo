use std::time::{Duration, SystemTime};

use crate::{
    AUTHORIZATION_TIMEOUT, AuthorizationGrant, BrowserOpener, CompletedAuthorization, HttpResponse,
    HttpTransport, OAuthError, PendingAuthorization, ProviderConfig, ProviderErrorCode,
    RefreshedTokenSet, Revocation, SecretString, TransportError, json,
};

/// The largest access or refresh token Olyvo accepts from a provider.
const MAX_TOKEN_BYTES: usize = 16 * 1024;
const MAX_SCOPE_COUNT: usize = 64;
const MAX_SCOPE_BYTES: usize = 256;
/// A year; longer lifetimes are a provider bug and would make the refresh skew
/// meaningless.
const MAX_EXPIRES_IN_SECS: u64 = 366 * 24 * 60 * 60;

/// Microsoft has no public per-application revoke endpoint (S5 §2.2). Local
/// deletion is the enforced step; the user is pointed at the account page.
pub const MICROSOFT_REVOKE_GUIDANCE: &str = "Microsoft has no per-app revoke endpoint. Olyvo \
     deleted the local credential; review connected apps at \
     https://account.live.com/consent/Manage or in your organization's Microsoft account \
     settings.";

/// What a revoke call actually achieved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeOutcome {
    /// The provider confirmed the token is no longer valid.
    Revoked,
    /// The provider reported the token as already invalid; local access is
    /// equally gone.
    AlreadyInvalid,
    /// The provider has no revoke endpoint; local deletion is all Olyvo can do.
    Unsupported { guidance: &'static str },
}

/// The token protocol client. It owns one [`HttpTransport`] and no state.
pub struct OAuthClient<T> {
    transport: T,
}

impl<T: HttpTransport> OAuthClient<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    /// Runs the whole loopback flow: PKCE, state, listener, browser, callback,
    /// and the authorization-code exchange, with the five-minute authorization
    /// timeout from ADR-0009.
    ///
    /// Blocks the calling thread for up to five minutes. Never call it on a UI
    /// thread.
    pub fn authorize<B: BrowserOpener>(
        &self,
        config: &ProviderConfig,
        browser: &B,
    ) -> Result<AuthorizationGrant, OAuthError> {
        self.authorize_with_timeout(config, browser, AUTHORIZATION_TIMEOUT)
    }

    /// [`Self::authorize`] with an explicit timeout; tests and tightly scoped
    /// UI flows use this so a failure does not take five minutes to surface.
    pub fn authorize_with_timeout<B: BrowserOpener>(
        &self,
        config: &ProviderConfig,
        browser: &B,
        timeout: Duration,
    ) -> Result<AuthorizationGrant, OAuthError> {
        let pending = PendingAuthorization::start(config, browser, timeout)?;
        let completed = pending.wait()?;
        self.exchange_code(config, &completed)
    }

    /// Like [`Self::authorize`], but binds the loopback listener to `port`
    /// instead of a random one. `0` means a random port. A provider that
    /// requires an exactly registered redirect URI (Dropbox) needs a fixed
    /// port; that value is a provider-configuration decision, not a protocol
    /// default.
    pub fn authorize_with_port<B: BrowserOpener>(
        &self,
        config: &ProviderConfig,
        browser: &B,
        timeout: Duration,
        port: u16,
    ) -> Result<AuthorizationGrant, OAuthError> {
        let pending = PendingAuthorization::start_with_port(config, browser, timeout, port)?;
        let completed = pending.wait()?;
        self.exchange_code(config, &completed)
    }

    /// Exchanges an authorization code for tokens. The refresh token is not
    /// stored; [`AuthorizationGrant::commit`] enforces storage before the
    /// access token is used.
    pub fn exchange_code(
        &self,
        config: &ProviderConfig,
        completed: &CompletedAuthorization,
    ) -> Result<AuthorizationGrant, OAuthError> {
        config.validate()?;
        if completed.provider() != config.provider() {
            return Err(OAuthError::ProviderMismatch);
        }

        let verifier = completed.verifier();
        let mut form: Vec<(&str, &str)> = vec![
            ("grant_type", "authorization_code"),
            ("code", completed.code().expose()),
            ("redirect_uri", completed.redirect_uri()),
            ("client_id", config.client_id()),
            ("code_verifier", verifier.verifier().expose()),
        ];
        if let Some(secret) = config.client_secret() {
            form.push(("client_secret", secret.expose()));
        }

        let response = self.post(config.provider().token_endpoint(), &form, None)?;
        let payload = parse_token_response(&response)?;
        let (access_token, refresh_token) = payload.into_parts();
        Ok(AuthorizationGrant::new(
            config.provider(),
            access_token,
            refresh_token,
        ))
    }

    /// Refreshes an access token.
    ///
    /// Microsoft returns a new refresh token on every refresh; Google/Dropbox
    /// may omit it, in which case [`RefreshedTokenSet::rotated_refresh_token`]
    /// is `None` and the stored value stays valid. `invalid_grant` maps to
    /// [`OAuthError::ReauthorizationRequired`]; this client never retries.
    pub fn refresh(
        &self,
        config: &ProviderConfig,
        refresh_token: &SecretString,
    ) -> Result<RefreshedTokenSet, OAuthError> {
        config.validate()?;

        let mut form: Vec<(&str, &str)> = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.expose()),
            ("client_id", config.client_id()),
        ];
        if let Some(secret) = config.client_secret() {
            form.push(("client_secret", secret.expose()));
        }

        let response = self.post(config.provider().token_endpoint(), &form, None)?;
        let payload = parse_token_response(&response)?;
        let (access_token, refresh_token) = payload.into_parts();
        Ok(RefreshedTokenSet::new(
            config.provider(),
            access_token,
            refresh_token,
        ))
    }

    /// Best-effort revocation at the provider endpoint.
    ///
    /// Google takes the token in the form body (never in the URL); Dropbox uses
    /// a Bearer header; Microsoft returns
    /// [`RevokeOutcome::Unsupported`] without any request. The caller deletes
    /// the local credential regardless.
    pub fn revoke(
        &self,
        config: &ProviderConfig,
        token: &SecretString,
    ) -> Result<RevokeOutcome, OAuthError> {
        config.validate()?;
        let provider = config.provider();
        match provider.revocation() {
            Revocation::LocalDeleteOnly => Ok(RevokeOutcome::Unsupported {
                guidance: MICROSOFT_REVOKE_GUIDANCE,
            }),
            Revocation::FormToken => {
                let url = provider
                    .revoke_endpoint()
                    .ok_or(OAuthError::Internal("missing revoke endpoint"))?;
                let response = self.post(url, &[("token", token.expose())], None)?;
                revoke_outcome(response.status())
            }
            Revocation::Bearer => {
                let url = provider
                    .revoke_endpoint()
                    .ok_or(OAuthError::Internal("missing revoke endpoint"))?;
                let response = self.post(url, &[], Some(token.expose()))?;
                revoke_outcome(response.status())
            }
        }
    }

    fn post(
        &self,
        url: &str,
        form: &[(&str, &str)],
        bearer: Option<&str>,
    ) -> Result<HttpResponse, OAuthError> {
        self.transport
            .post_form(url, form, bearer)
            .map_err(|error| match error {
                TransportError::Timeout => OAuthError::TransportTimeout,
                TransportError::Failed => OAuthError::TransportFailure,
            })
    }
}

fn revoke_outcome(status: u16) -> Result<RevokeOutcome, OAuthError> {
    match status {
        200..=299 => Ok(RevokeOutcome::Revoked),
        // Google answers 400 for an already-invalid token; Dropbox answers 401.
        400 | 401 => Ok(RevokeOutcome::AlreadyInvalid),
        status => Err(OAuthError::RevokeRejected { status }),
    }
}

struct TokenPayload {
    access_token: SecretString,
    refresh_token: Option<SecretString>,
    expires_at: Option<SystemTime>,
    scope: Vec<String>,
}

impl TokenPayload {
    fn into_parts(self) -> (crate::AccessToken, Option<SecretString>) {
        let Self {
            access_token,
            refresh_token,
            expires_at,
            scope,
        } = self;
        (
            crate::AccessToken::new(access_token, "Bearer".to_owned(), expires_at, scope),
            refresh_token,
        )
    }
}

fn parse_token_response(response: &HttpResponse) -> Result<TokenPayload, OAuthError> {
    let status = response.status();
    if (200..300).contains(&status) {
        return parse_token_body(response.body());
    }

    if (400..500).contains(&status) && status != 429 {
        let error = json::parse_flat_object(response.body())
            .ok()
            .and_then(|object| object.get_str("error").map(ProviderErrorCode::sanitize))
            .unwrap_or_else(|| ProviderErrorCode::sanitize(""));
        return Err(match error.as_str() {
            "invalid_grant" | "access_denied" => OAuthError::ReauthorizationRequired,
            "consent_required"
            | "interaction_required"
            | "admin_policy_enforced"
            | "admin_consent_required" => OAuthError::ConsentRequired { error },
            "invalid_client" | "unauthorized_client" => OAuthError::InvalidClient,
            "invalid_scope" => OAuthError::ScopeRejected,
            _ => OAuthError::TokenEndpoint { status, error },
        });
    }

    if status == 429 || (500..600).contains(&status) {
        return Err(OAuthError::TokenEndpointUnavailable { status });
    }

    Err(OAuthError::TokenEndpoint {
        status,
        error: ProviderErrorCode::sanitize(""),
    })
}

fn parse_token_body(body: &str) -> Result<TokenPayload, OAuthError> {
    let object = json::parse_flat_object(body)
        .map_err(|_| OAuthError::InvalidTokenResponse("malformed JSON"))?;

    let access_token = match object.get_str("access_token") {
        Some(value) if !value.is_empty() && value.len() <= MAX_TOKEN_BYTES => {
            SecretString::from_static(value)
        }
        _ => return Err(OAuthError::InvalidTokenResponse("access_token")),
    };

    let token_type = object
        .get_str("token_type")
        .ok_or(OAuthError::InvalidTokenResponse("token_type"))?;
    if !token_type.eq_ignore_ascii_case("bearer") {
        return Err(OAuthError::UnsupportedTokenType);
    }

    let refresh_token = if object.contains("refresh_token") {
        match object.get_str("refresh_token") {
            Some(value) if !value.is_empty() && value.len() <= MAX_TOKEN_BYTES => {
                Some(SecretString::from_static(value))
            }
            _ => return Err(OAuthError::InvalidTokenResponse("refresh_token")),
        }
    } else {
        None
    };

    let expires_at = if object.contains("expires_in") {
        let seconds = object
            .get_u64("expires_in")
            .filter(|seconds| *seconds <= MAX_EXPIRES_IN_SECS)
            .ok_or(OAuthError::InvalidTokenResponse("expires_in"))?;
        SystemTime::now().checked_add(Duration::from_secs(seconds))
    } else {
        None
    };

    let scope = if object.contains("scope") {
        parse_scope(
            object
                .get_str("scope")
                .ok_or(OAuthError::InvalidTokenResponse("scope"))?,
        )?
    } else {
        Vec::new()
    };

    Ok(TokenPayload {
        access_token,
        refresh_token,
        expires_at,
        scope,
    })
}

fn parse_scope(scope: &str) -> Result<Vec<String>, OAuthError> {
    let values = scope
        .split(' ')
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if values.len() > MAX_SCOPE_COUNT || values.iter().any(|value| value.len() > MAX_SCOPE_BYTES) {
        return Err(OAuthError::InvalidTokenResponse("scope"));
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use super::*;
    use crate::{PkceVerifier, Provider, ProviderConfig, TEST_CLIENT_ID};

    const ACCESS_SENTINEL: &str = "sentinel-access-e7b1";
    const REFRESH_SENTINEL: &str = "sentinel-refresh-93fa";
    const CODE_SENTINEL: &str = "sentinel-code-4d0c";
    const DESCRIPTION_SENTINEL: &str = "sentinel-description-8a26";

    #[derive(Clone, Default)]
    struct MockTransport {
        shared: Arc<Shared>,
    }

    #[derive(Default)]
    struct Shared {
        responses: Mutex<VecDeque<Result<HttpResponse, TransportError>>>,
        requests: Mutex<Vec<RecordedRequest>>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedRequest {
        url: String,
        form: Vec<(String, String)>,
        bearer: Option<String>,
    }

    impl RecordedRequest {
        fn value(&self, key: &str) -> Option<&str> {
            self.form
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        }
    }

    impl MockTransport {
        fn new() -> Self {
            Self::default()
        }

        fn reply(&self, status: u16, body: &str) {
            self.shared
                .responses
                .lock()
                .unwrap()
                .push_back(Ok(HttpResponse::new(status, body.to_owned())));
        }

        fn fail(&self, error: TransportError) {
            self.shared.responses.lock().unwrap().push_back(Err(error));
        }

        fn last_request(&self) -> RecordedRequest {
            self.shared
                .requests
                .lock()
                .unwrap()
                .last()
                .cloned()
                .expect("a request was sent")
        }

        fn request_count(&self) -> usize {
            self.shared.requests.lock().unwrap().len()
        }
    }

    impl HttpTransport for MockTransport {
        fn post_form(
            &self,
            url: &str,
            form: &[(&str, &str)],
            bearer: Option<&str>,
        ) -> Result<HttpResponse, TransportError> {
            self.shared.requests.lock().unwrap().push(RecordedRequest {
                url: url.to_owned(),
                form: form
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
                bearer: bearer.map(str::to_owned),
            });
            self.shared
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("mock response queued")
        }
    }

    fn config(provider: Provider) -> ProviderConfig {
        ProviderConfig::placeholder(provider)
    }

    fn completed(provider: Provider) -> CompletedAuthorization {
        CompletedAuthorization::new(
            provider,
            SecretString::from_static(CODE_SENTINEL),
            PkceVerifier::from_verifier(&"a".repeat(43)).unwrap(),
            "http://127.0.0.1:49152/callback".to_owned(),
        )
    }

    fn success_body() -> String {
        format!(
            r#"{{"access_token":"{ACCESS_SENTINEL}","token_type":"Bearer","expires_in":3600,"refresh_token":"{REFRESH_SENTINEL}","scope":"scope.one scope.two"}}"#
        )
    }

    #[test]
    fn exchange_sends_pkce_and_returns_tokens() {
        let transport = MockTransport::new();
        transport.reply(200, &success_body());
        let client = OAuthClient::new(transport.clone());

        let grant = client
            .exchange_code(&config(Provider::Google), &completed(Provider::Google))
            .unwrap();
        assert_eq!(grant.refresh_token().unwrap().expose(), REFRESH_SENTINEL);
        assert_eq!(grant.scope(), ["scope.one", "scope.two"]);
        assert!(grant.expires_at().unwrap() > SystemTime::now());

        let request = transport.last_request();
        assert_eq!(request.url, Provider::Google.token_endpoint());
        assert_eq!(request.bearer, None);
        assert_eq!(request.value("grant_type"), Some("authorization_code"));
        assert_eq!(request.value("code"), Some(CODE_SENTINEL));
        assert_eq!(
            request.value("code_verifier"),
            Some("a".repeat(43).as_str())
        );
        assert_eq!(
            request.value("redirect_uri"),
            Some("http://127.0.0.1:49152/callback")
        );
        assert_eq!(request.value("client_id"), Some(TEST_CLIENT_ID));
        assert_eq!(request.value("client_secret"), None);
    }

    #[test]
    fn google_secret_is_sent_only_when_configured() {
        let transport = MockTransport::new();
        transport.reply(200, &success_body());
        let client = OAuthClient::new(transport.clone());
        let config = config(Provider::Google)
            .with_client_secret(SecretString::from_static("google-secret-sentinel"))
            .unwrap();
        let _grant = client
            .exchange_code(&config, &completed(Provider::Google))
            .unwrap();
        assert_eq!(
            transport.last_request().value("client_secret"),
            Some("google-secret-sentinel")
        );
    }

    #[test]
    fn provider_mismatch_is_rejected_before_any_request() {
        let transport = MockTransport::new();
        let client = OAuthClient::new(transport.clone());
        let error = client
            .exchange_code(&config(Provider::Google), &completed(Provider::Dropbox))
            .unwrap_err();
        assert_eq!(error, OAuthError::ProviderMismatch);
        assert_eq!(transport.request_count(), 0);
    }

    #[test]
    fn refresh_replaces_the_microsoft_token() {
        let transport = MockTransport::new();
        transport.reply(
            200,
            &format!(
                r#"{{"access_token":"{ACCESS_SENTINEL}","token_type":"Bearer","expires_in":3599,"refresh_token":"rotated-refresh-sentinel"}}"#
            ),
        );
        let client = OAuthClient::new(transport.clone());
        let old = SecretString::from_static(REFRESH_SENTINEL);

        let set = client.refresh(&config(Provider::OneDrive), &old).unwrap();
        assert_eq!(
            set.rotated_refresh_token().unwrap().expose(),
            "rotated-refresh-sentinel"
        );
        assert_eq!(set.provider(), Provider::OneDrive);

        let request = transport.last_request();
        assert_eq!(request.url, Provider::OneDrive.token_endpoint());
        assert_eq!(request.value("grant_type"), Some("refresh_token"));
        assert_eq!(request.value("refresh_token"), Some(REFRESH_SENTINEL));
        assert_eq!(request.value("client_id"), Some(TEST_CLIENT_ID));

        let mut persisted = None;
        let token = set
            .commit(|rotated| {
                persisted = rotated.map(|value| value.expose().to_owned());
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(persisted.as_deref(), Some("rotated-refresh-sentinel"));
        assert_eq!(token.token().expose(), ACCESS_SENTINEL);
    }

    #[test]
    fn refresh_keeps_the_old_token_when_the_response_omits_one() {
        for provider in [Provider::Google, Provider::Dropbox] {
            let transport = MockTransport::new();
            transport.reply(
                200,
                &format!(
                    r#"{{"access_token":"{ACCESS_SENTINEL}","token_type":"Bearer","expires_in":3600}}"#
                ),
            );
            let client = OAuthClient::new(transport.clone());
            let set = client
                .refresh(
                    &config(provider),
                    &SecretString::from_static(REFRESH_SENTINEL),
                )
                .unwrap();
            assert!(set.rotated_refresh_token().is_none(), "{provider}");
            let token = set.commit(|rotated| {
                assert!(rotated.is_none());
                Ok::<(), ()>(())
            });
            assert!(token.is_ok(), "{provider}");
        }
    }

    #[test]
    fn invalid_grant_maps_to_reauthorization_without_leaking_the_body() {
        let transport = MockTransport::new();
        transport.reply(
            400,
            &format!(
                r#"{{"error":"invalid_grant","error_description":"{DESCRIPTION_SENTINEL}","access_token":"{ACCESS_SENTINEL}"}}"#
            ),
        );
        let client = OAuthClient::new(transport.clone());
        let error = client
            .refresh(
                &config(Provider::Google),
                &SecretString::from_static(REFRESH_SENTINEL),
            )
            .unwrap_err();
        assert_eq!(error, OAuthError::ReauthorizationRequired);
        assert!(error.requires_reauthorization());
        let rendered = format!("{error:?} {error}");
        for sentinel in [DESCRIPTION_SENTINEL, ACCESS_SENTINEL, REFRESH_SENTINEL] {
            assert!(!rendered.contains(sentinel), "leaked {sentinel}");
        }
    }

    #[test]
    fn provider_error_codes_are_mapped_and_kept() {
        let cases = [
            (r#"{"error":"invalid_client"}"#, OAuthError::InvalidClient),
            (r#"{"error":"invalid_scope"}"#, OAuthError::ScopeRejected),
            (
                r#"{"error":"consent_required"}"#,
                OAuthError::ConsentRequired {
                    error: ProviderErrorCode::sanitize("consent_required"),
                },
            ),
        ];
        for (body, expected) in cases {
            let transport = MockTransport::new();
            transport.reply(400, body);
            let client = OAuthClient::new(transport.clone());
            let error = client
                .exchange_code(&config(Provider::OneDrive), &completed(Provider::OneDrive))
                .unwrap_err();
            assert_eq!(error, expected, "for {body}");
        }
    }

    #[test]
    fn unknown_and_non_json_errors_never_include_the_body() {
        let transport = MockTransport::new();
        transport.reply(
            400,
            &format!(r#"{{"error":"weird_error","note":"{DESCRIPTION_SENTINEL}"}}"#),
        );
        let client = OAuthClient::new(transport.clone());
        let error = client
            .exchange_code(&config(Provider::Google), &completed(Provider::Google))
            .unwrap_err();
        assert_eq!(
            error,
            OAuthError::TokenEndpoint {
                status: 400,
                error: ProviderErrorCode::sanitize("weird_error"),
            }
        );
        assert!(format!("{error}").contains("weird_error"));
        assert!(!format!("{error:?} {error}").contains(DESCRIPTION_SENTINEL));

        let transport = MockTransport::new();
        transport.reply(400, &format!("not json {DESCRIPTION_SENTINEL}"));
        let client = OAuthClient::new(transport.clone());
        let error = client
            .exchange_code(&config(Provider::Google), &completed(Provider::Google))
            .unwrap_err();
        assert!(!format!("{error:?} {error}").contains(DESCRIPTION_SENTINEL));
        assert!(matches!(
            error,
            OAuthError::TokenEndpoint { status: 400, .. }
        ));
    }

    #[test]
    fn unavailable_and_transport_errors_are_retryable() {
        for status in [429_u16, 500, 503] {
            let transport = MockTransport::new();
            transport.reply(status, "upstream trouble");
            let client = OAuthClient::new(transport.clone());
            let error = client
                .refresh(
                    &config(Provider::Google),
                    &SecretString::from_static(REFRESH_SENTINEL),
                )
                .unwrap_err();
            assert_eq!(error, OAuthError::TokenEndpointUnavailable { status });
            assert!(error.is_retryable());
        }

        for (transport_error, expected) in [
            (TransportError::Timeout, OAuthError::TransportTimeout),
            (TransportError::Failed, OAuthError::TransportFailure),
        ] {
            let transport = MockTransport::new();
            transport.fail(transport_error);
            let client = OAuthClient::new(transport.clone());
            let error = client
                .refresh(
                    &config(Provider::Google),
                    &SecretString::from_static(REFRESH_SENTINEL),
                )
                .unwrap_err();
            assert_eq!(error, expected);
            assert!(error.is_retryable());
        }
    }

    #[test]
    fn malformed_token_responses_are_rejected() {
        let cases = [
            ("{", "malformed JSON"),
            ("{}", "access_token"),
            (r#"{"access_token":"a","token_type":"mac"}"#, "unsupported"),
            (
                r#"{"access_token":"a","token_type":"Bearer","expires_in":"soon"}"#,
                "expires_in",
            ),
            (
                r#"{"access_token":"a","token_type":"Bearer","refresh_token":3}"#,
                "refresh_token",
            ),
            (
                r#"{"access_token":"","token_type":"Bearer"}"#,
                "access_token",
            ),
        ];
        for (body, expected) in cases {
            let transport = MockTransport::new();
            transport.reply(200, body);
            let client = OAuthClient::new(transport.clone());
            let error = client
                .exchange_code(&config(Provider::Google), &completed(Provider::Google))
                .unwrap_err();
            if expected == "unsupported" {
                assert_eq!(error, OAuthError::UnsupportedTokenType);
            } else {
                assert_eq!(error, OAuthError::InvalidTokenResponse(expected), "{body}");
            }
        }
    }

    #[test]
    fn google_revoke_uses_the_body_and_never_the_url() {
        let transport = MockTransport::new();
        transport.reply(200, "{}");
        let client = OAuthClient::new(transport.clone());
        let token = SecretString::from_static(REFRESH_SENTINEL);
        assert_eq!(
            client.revoke(&config(Provider::Google), &token).unwrap(),
            RevokeOutcome::Revoked
        );
        let request = transport.last_request();
        assert_eq!(request.url, "https://oauth2.googleapis.com/revoke");
        assert_eq!(request.value("token"), Some(REFRESH_SENTINEL));
        assert!(!request.url.contains(REFRESH_SENTINEL));
        assert_eq!(request.bearer, None);

        let transport = MockTransport::new();
        transport.reply(400, "{}");
        let client = OAuthClient::new(transport.clone());
        assert_eq!(
            client.revoke(&config(Provider::Google), &token).unwrap(),
            RevokeOutcome::AlreadyInvalid
        );
    }

    #[test]
    fn dropbox_revoke_uses_a_bearer_header() {
        let transport = MockTransport::new();
        transport.reply(200, "null");
        let client = OAuthClient::new(transport.clone());
        let token = SecretString::from_static(REFRESH_SENTINEL);
        assert_eq!(
            client.revoke(&config(Provider::Dropbox), &token).unwrap(),
            RevokeOutcome::Revoked
        );
        let request = transport.last_request();
        assert_eq!(
            request.url,
            "https://api.dropboxapi.com/2/auth/token/revoke"
        );
        assert_eq!(request.bearer.as_deref(), Some(REFRESH_SENTINEL));
        assert!(request.form.is_empty());

        let transport = MockTransport::new();
        transport.reply(401, "{}");
        let client = OAuthClient::new(transport.clone());
        assert_eq!(
            client.revoke(&config(Provider::Dropbox), &token).unwrap(),
            RevokeOutcome::AlreadyInvalid
        );
    }

    #[test]
    fn microsoft_revoke_is_local_only() {
        let transport = MockTransport::new();
        let client = OAuthClient::new(transport.clone());
        let outcome = client
            .revoke(
                &config(Provider::OneDrive),
                &SecretString::from_static(REFRESH_SENTINEL),
            )
            .unwrap();
        match outcome {
            RevokeOutcome::Unsupported { guidance } => {
                assert!(guidance.contains("Microsoft"));
                assert!(!guidance.contains(REFRESH_SENTINEL));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(transport.request_count(), 0);
    }

    #[test]
    fn revoke_rejection_is_reported_without_the_token() {
        let transport = MockTransport::new();
        transport.reply(503, "down");
        let client = OAuthClient::new(transport.clone());
        let error = client
            .revoke(
                &config(Provider::Dropbox),
                &SecretString::from_static(REFRESH_SENTINEL),
            )
            .unwrap_err();
        assert_eq!(error, OAuthError::RevokeRejected { status: 503 });
        assert!(!format!("{error:?} {error}").contains(REFRESH_SENTINEL));
    }

    #[test]
    fn scope_parsing_is_bounded() {
        assert_eq!(
            parse_scope("  one   two ").unwrap(),
            ["one".to_owned(), "two".to_owned()]
        );
        assert!(parse_scope("").unwrap().is_empty());
        let long = "x".repeat(MAX_SCOPE_BYTES + 1);
        assert!(parse_scope(&long).is_err());
        let many = std::iter::repeat_n("scope", MAX_SCOPE_COUNT + 1)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(parse_scope(&many).is_err());
    }
}

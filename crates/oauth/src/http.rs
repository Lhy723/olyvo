use std::{fmt, time::Duration};

use zeroize::Zeroizing;

/// Sent to every provider endpoint. No token, account id or path is included.
pub const USER_AGENT: &str = "Olyvo/0.1 (+https://olyvo.example; oauth)";

/// Token and revoke requests are small and local; a stalled endpoint must not
/// pin a background task for long.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest response body Olyvo will read from a provider.
pub const MAX_RESPONSE_BYTES: u64 = 64 * 1024;

/// Why a request did not produce an HTTP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    /// The request hit the configured timeout.
    Timeout,
    /// DNS, TCP, TLS or protocol failure. The underlying message is dropped so
    /// a URL, host or library detail can never reach a log.
    Failed,
}

/// An HTTP response waiting to be parsed. The body is zeroized on drop and is
/// redacted in `Debug`.
pub struct HttpResponse {
    status: u16,
    body: Zeroizing<String>,
}

impl HttpResponse {
    /// For transport implementations and test doubles.
    pub fn new(status: u16, body: String) -> Self {
        Self {
            status,
            body: Zeroizing::new(body),
        }
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn body(&self) -> &str {
        self.body.as_str()
    }
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field(
                "body",
                &format_args!("<redacted {} bytes>", self.body.len()),
            )
            .finish()
    }
}

/// The only network seam in the crate. Production uses [`UreqTransport`];
/// tests use an in-memory double, so no test touches the network.
pub trait HttpTransport: Send + Sync {
    /// POST an `application/x-www-form-urlencoded` body. `bearer` is sent as an
    /// `Authorization: Bearer` header when present. Implementations must not
    /// follow redirects or log the URL, form or headers.
    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        bearer: Option<&str>,
    ) -> Result<HttpResponse, TransportError>;
}

/// Blocking HTTPS client over rustls (no OpenSSL).
///
/// Configuration is deliberately strict: no redirects (a redirect could move
/// a token request to another origin), no proxy at all (including
/// `ALL_PROXY`/`HTTPS_PROXY`/`HTTP_PROXY` inherited by ureq by default), and a
/// bounded body.
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    pub fn new() -> Self {
        Self::with_timeout(REQUEST_TIMEOUT)
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            agent: agent_config(timeout).into(),
        }
    }
}

/// Builds the strict agent configuration.
///
/// `ureq::Config::default()` inherits `ALL_PROXY`/`HTTPS_PROXY`/`HTTP_PROXY`
/// from the environment; token and revoke requests carry bearer credentials,
/// so the path must be fixed and never selected by the process environment.
fn agent_config(timeout: Duration) -> ureq::config::Config {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .http_status_as_error(false)
        .proxy(None)
        .build()
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpTransport for UreqTransport {
    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        bearer: Option<&str>,
    ) -> Result<HttpResponse, TransportError> {
        let mut request = self
            .agent
            .post(url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .header("User-Agent", USER_AGENT);
        if let Some(token) = bearer {
            let header = Zeroizing::new(format!("Bearer {token}"));
            request = request.header("Authorization", header.as_str());
        }

        let mut response = request
            .send_form(form.iter().copied())
            .map_err(map_ureq_error)?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_string()
            .map_err(map_ureq_error)?;
        Ok(HttpResponse::new(status, body))
    }
}

fn map_ureq_error(error: ureq::Error) -> TransportError {
    match error {
        ureq::Error::Timeout(_) => TransportError::Timeout,
        // Everything else is reduced to an opaque kind: the library message can
        // contain a host or URL, and no caller may log it.
        _ => TransportError::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-http-body-7d3e";

    #[test]
    fn response_debug_redacts_the_body() {
        let response = HttpResponse::new(200, format!(r#"{{"access_token":"{SENTINEL}"}}"#));
        let rendered = format!("{response:?}");
        assert!(rendered.contains("200"));
        assert!(rendered.contains("<redacted"));
        assert!(!rendered.contains(SENTINEL));
    }

    #[test]
    fn transport_constructs_without_network_access() {
        let _transport = UreqTransport::with_timeout(Duration::from_millis(50));
    }

    #[test]
    fn environment_proxies_and_redirects_are_disabled() {
        let config = agent_config(Duration::from_secs(30));
        assert!(
            config.proxy().is_none(),
            "ureq must not inherit ALL_PROXY/HTTPS_PROXY/HTTP_PROXY"
        );
        assert_eq!(config.max_redirects(), 0);
        assert!(!config.http_status_as_error());
    }

    #[test]
    fn user_agent_contains_no_secret() {
        assert!(!USER_AGENT.contains(SENTINEL));
        assert!(USER_AGENT.starts_with("Olyvo/"));
    }
}

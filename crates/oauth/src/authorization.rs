use std::{
    fmt,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    time::{Duration, Instant},
};

use url::{Url, form_urlencoded};

use crate::{
    OAuthError, PkceVerifier, Provider, ProviderConfig, ProviderErrorCode, SecretString, State,
};

/// The authorization step must finish within five minutes (ADR-0009).
pub const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(300);

/// The one path the loopback listener answers.
pub const CALLBACK_PATH: &str = "/callback";

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const CONNECTION_READ_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_REQUEST_BYTES: usize = 8 * 1024;
const MAX_CODE_BYTES: usize = 8 * 1024;

const SUCCESS_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Olyvo</title></head><body><h1>Sign-in received</h1><p>Olyvo received the sign-in response and is finishing the connection. You can close this window and return to the app.</p></body></html>";
const DENIED_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Olyvo</title></head><body><h1>Sign-in cancelled</h1><p>Olyvo did not receive access. You can close this window and try again from the app.</p></body></html>";
const REJECTED_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Olyvo</title></head><body><h1>Sign-in response rejected</h1><p>This response did not match the request Olyvo made. You can close this window and try again from the app.</p></body></html>";
const NOT_FOUND_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Olyvo</title></head><body><h1>Not found</h1></body></html>";

/// Opens the system browser. The production implementation is platform code;
/// tests use a double, so this crate never launches a process itself.
pub trait BrowserOpener {
    fn open(&self, authorize_url: &str) -> Result<(), BrowserError>;
}

/// The browser could not be started. It carries no detail: the URL contains
/// the state and must not be logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserError;

impl fmt::Display for BrowserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the system browser could not be opened")
    }
}

/// A validated callback plus the secrets needed to exchange its code.
pub struct CompletedAuthorization {
    provider: Provider,
    code: SecretString,
    verifier: PkceVerifier,
    redirect_uri: String,
}

impl CompletedAuthorization {
    #[cfg(test)]
    pub(crate) fn new(
        provider: Provider,
        code: SecretString,
        verifier: PkceVerifier,
        redirect_uri: String,
    ) -> Self {
        Self {
            provider,
            code,
            verifier,
            redirect_uri,
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub(crate) fn code(&self) -> &SecretString {
        &self.code
    }

    pub(crate) fn verifier(&self) -> &PkceVerifier {
        &self.verifier
    }

    pub(crate) fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }
}

impl fmt::Debug for CompletedAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompletedAuthorization")
            .field("provider", &self.provider)
            .field("code", &"<redacted>")
            .field("verifier", &"<redacted>")
            .field("redirect_uri", &self.redirect_uri)
            .finish()
    }
}

/// A one-shot loopback authorization in progress.
///
/// The listener binds only `127.0.0.1` on a random port (`start`) or a fixed
/// port (`start_with_port`), accepts only `GET /callback` with a matching
/// `Host: 127.0.0.1:<port>` and `state`, and serves a CSP-locked page that
/// never shows the code or a token.
pub struct PendingAuthorization {
    provider: Provider,
    redirect_uri: String,
    authorize_url: String,
    verifier: PkceVerifier,
    state: State,
    listener: TcpListener,
    timeout: Duration,
}

impl PendingAuthorization {
    /// Binds a random loopback port, generates PKCE + state, builds the
    /// authorization URL and asks `browser` to open it.
    pub fn start<B: BrowserOpener>(
        config: &ProviderConfig,
        browser: &B,
        timeout: Duration,
    ) -> Result<Self, OAuthError> {
        Self::start_with_port(config, browser, timeout, 0)
    }

    /// `port` is the loopback port; `0` chooses a free one. Dropbox registers
    /// an exact redirect URI, so production Dropbox may need a fixed port.
    pub fn start_with_port<B: BrowserOpener>(
        config: &ProviderConfig,
        browser: &B,
        timeout: Duration,
        port: u16,
    ) -> Result<Self, OAuthError> {
        config.validate()?;
        if timeout.is_zero() {
            return Err(OAuthError::AuthorizationTimeout);
        }

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .map_err(|_| OAuthError::ListenerUnavailable)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| OAuthError::ListenerUnavailable)?;
        let port = listener
            .local_addr()
            .map_err(|_| OAuthError::ListenerUnavailable)?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");

        let verifier = PkceVerifier::generate()?;
        let state = State::generate()?;
        let authorize_url = build_authorize_url(
            config,
            &redirect_uri,
            state.expose(),
            &verifier.challenge_s256(),
        )?;

        browser
            .open(&authorize_url)
            .map_err(|_| OAuthError::BrowserUnavailable)?;

        Ok(Self {
            provider: config.provider(),
            redirect_uri,
            authorize_url,
            verifier,
            state,
            listener,
            timeout,
        })
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// The URL handed to the browser. Contains `state`; do not log it.
    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Blocks until a valid callback or the deadline. Must not run on a UI
    /// thread.
    ///
    /// A request with the wrong `Host`, path or `state` is answered and
    /// ignored; the listener keeps waiting for the real callback. If only
    /// mismatched callbacks arrived, the error is [`OAuthError::StateMismatch`]
    /// rather than a bare timeout.
    pub fn wait(self) -> Result<CompletedAuthorization, OAuthError> {
        let deadline = Instant::now()
            .checked_add(self.timeout)
            .ok_or(OAuthError::AuthorizationTimeout)?;
        let mut saw_state_mismatch = false;

        loop {
            if Instant::now() >= deadline {
                return Err(if saw_state_mismatch {
                    OAuthError::StateMismatch
                } else {
                    OAuthError::AuthorizationTimeout
                });
            }

            let Some(stream) = accept_until(&self.listener, deadline)? else {
                continue;
            };

            match self.handle(stream) {
                CallbackResult::Pending => continue,
                CallbackResult::StateMismatch => {
                    saw_state_mismatch = true;
                    continue;
                }
                CallbackResult::Denied { error } => {
                    return Err(OAuthError::AuthorizationDenied { error });
                }
                CallbackResult::Malformed(reason) => {
                    return Err(OAuthError::MalformedCallback(reason));
                }
                CallbackResult::Code(code) => {
                    return Ok(CompletedAuthorization {
                        provider: self.provider,
                        code,
                        verifier: self.verifier,
                        redirect_uri: self.redirect_uri,
                    });
                }
            }
        }
    }

    fn expected_host(&self) -> String {
        self.redirect_uri
            .strip_prefix("http://")
            .and_then(|rest| rest.split('/').next())
            .unwrap_or_default()
            .to_owned()
    }

    fn handle(&self, stream: TcpStream) -> CallbackResult {
        let Some(request) = read_request(&stream) else {
            let _ = respond(&stream, "400 Bad Request", REJECTED_PAGE);
            return CallbackResult::Pending;
        };

        if request.method != "GET" {
            let _ = respond(&stream, "405 Method Not Allowed", NOT_FOUND_PAGE);
            return CallbackResult::Pending;
        }

        // DNS-rebinding defense: the browser must have addressed this exact
        // loopback listener. A missing or foreign Host is never answered with a
        // redirect or the code.
        if request.host.as_deref() != Some(self.expected_host().as_str()) {
            let _ = respond(&stream, "400 Bad Request", REJECTED_PAGE);
            return CallbackResult::Pending;
        }

        let (path, query) = match request.target.split_once('?') {
            Some((path, query)) => (path, query),
            None => (request.target.as_str(), ""),
        };
        if path != CALLBACK_PATH {
            let _ = respond(&stream, "404 Not Found", NOT_FOUND_PAGE);
            return CallbackResult::Pending;
        }

        let Ok(params) = collect_parameters(query) else {
            // A duplicate parameter cannot come from a well-formed browser
            // redirect; answer it and keep waiting instead of letting any
            // local process end the flow.
            let _ = respond(&stream, "400 Bad Request", REJECTED_PAGE);
            return CallbackResult::Pending;
        };

        let Some(state) = params.state else {
            let _ = respond(&stream, "400 Bad Request", REJECTED_PAGE);
            return CallbackResult::StateMismatch;
        };
        if !self.state.matches(&state) {
            let _ = respond(&stream, "400 Bad Request", REJECTED_PAGE);
            return CallbackResult::StateMismatch;
        }

        if let Some(error) = params.error {
            let _ = respond(&stream, "200 OK", DENIED_PAGE);
            return CallbackResult::Denied {
                error: ProviderErrorCode::sanitize(&error),
            };
        }

        let Some(code) = params.code else {
            let _ = respond(&stream, "400 Bad Request", REJECTED_PAGE);
            return CallbackResult::Malformed("missing code");
        };
        if code.is_empty() || code.len() > MAX_CODE_BYTES {
            let _ = respond(&stream, "400 Bad Request", REJECTED_PAGE);
            return CallbackResult::Malformed("code length");
        }

        let _ = respond(&stream, "200 OK", SUCCESS_PAGE);
        CallbackResult::Code(SecretString::new(code))
    }
}

impl fmt::Debug for PendingAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAuthorization")
            .field("provider", &self.provider)
            .field("redirect_uri", &self.redirect_uri)
            .field("authorize_url", &"<redacted>")
            .field("timeout", &self.timeout)
            .finish()
    }
}

fn build_authorize_url(
    config: &ProviderConfig,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> Result<String, OAuthError> {
    let mut url = Url::parse(config.provider().authorization_endpoint())
        .map_err(|_| OAuthError::Internal("authorization endpoint"))?;
    let scope = config.scope_parameter();
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", config.client_id());
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("scope", &scope);
        query.append_pair("state", state);
        query.append_pair("code_challenge", challenge);
        query.append_pair("code_challenge_method", "S256");
        for (key, value) in config.provider().authorization_params() {
            query.append_pair(key, value);
        }
    }
    Ok(url.into())
}

enum CallbackResult {
    Pending,
    StateMismatch,
    Denied { error: ProviderErrorCode },
    Malformed(&'static str),
    Code(SecretString),
}

struct Request {
    method: String,
    target: String,
    host: Option<String>,
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    let mut reader = stream;

    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                bytes.extend_from_slice(&chunk[..read]);
                if bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if bytes.len() >= MAX_REQUEST_BYTES {
                    return None;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    if bytes.is_empty() || bytes.len() > MAX_REQUEST_BYTES {
        return None;
    }

    let head = std::str::from_utf8(&bytes).ok()?;
    let head = head.split("\r\n\r\n").next().unwrap_or(head);
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?.to_owned();
    let version = request_line.next()?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }

    let mut host = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            host = Some(value.trim().to_owned());
        }
    }

    Some(Request {
        method,
        target,
        host,
    })
}

#[derive(Default)]
struct Parameters {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

fn collect_parameters(query: &str) -> Result<Parameters, ()> {
    let mut parameters = Parameters::default();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let slot = match key.as_ref() {
            "state" => &mut parameters.state,
            "code" => &mut parameters.code,
            "error" => &mut parameters.error,
            _ => continue,
        };
        if slot.is_some() {
            return Err(());
        }
        *slot = Some(value.into_owned());
    }
    Ok(parameters)
}

fn accept_until(
    listener: &TcpListener,
    deadline: Instant,
) -> Result<Option<TcpStream>, OAuthError> {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(CONNECTION_READ_TIMEOUT));
                return Ok(Some(stream));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(OAuthError::ListenerUnavailable),
        }
    }
}

fn respond(stream: &TcpStream, status: &str, body: &str) -> io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {length}\r\n\
         Cache-Control: no-store\r\n\
         Pragma: no-cache\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'none'; \
         form-action 'none'\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        length = body.len(),
    );
    let mut writer = stream;
    writer.write_all(response.as_bytes())?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        io::{Read, Write},
        net::{SocketAddr, TcpStream},
        sync::{
            Arc, Mutex,
            mpsc::{self, Receiver, Sender},
        },
        thread,
        time::Duration,
    };

    use super::*;
    use crate::{
        HttpResponse, HttpTransport, OAuthClient, Provider, ProviderConfig, TransportError,
    };

    const CODE_SENTINEL: &str = "sentinel-callback-code-1f7c";
    const ACCESS_SENTINEL: &str = "sentinel-access-60a2";

    struct NoopBrowser;

    impl BrowserOpener for NoopBrowser {
        fn open(&self, _authorize_url: &str) -> Result<(), BrowserError> {
            Ok(())
        }
    }

    struct FailingBrowser;

    impl BrowserOpener for FailingBrowser {
        fn open(&self, _authorize_url: &str) -> Result<(), BrowserError> {
            Err(BrowserError)
        }
    }

    /// A fake browser that extracts `redirect_uri` and `state` from the
    /// authorization URL, then performs one loopback callback.
    struct CallbackBrowser {
        sender: Mutex<Option<Sender<String>>>,
        authorize_url: Arc<Mutex<Option<String>>>,
    }

    impl CallbackBrowser {
        fn new() -> (Self, Receiver<String>, Arc<Mutex<Option<String>>>) {
            let (sender, receiver) = mpsc::channel();
            let authorize_url = Arc::new(Mutex::new(None));
            (
                Self {
                    sender: Mutex::new(Some(sender)),
                    authorize_url: Arc::clone(&authorize_url),
                },
                receiver,
                authorize_url,
            )
        }
    }

    impl BrowserOpener for CallbackBrowser {
        fn open(&self, authorize_url: &str) -> Result<(), BrowserError> {
            *self.authorize_url.lock().map_err(|_| BrowserError)? = Some(authorize_url.to_owned());
            let url = Url::parse(authorize_url).map_err(|_| BrowserError)?;
            let redirect_uri = url
                .query_pairs()
                .find(|(key, _)| key == "redirect_uri")
                .map(|(_, value)| value.into_owned())
                .ok_or(BrowserError)?;
            let state = url
                .query_pairs()
                .find(|(key, _)| key == "state")
                .map(|(_, value)| value.into_owned())
                .ok_or(BrowserError)?;
            let sender = self
                .sender
                .lock()
                .map_err(|_| BrowserError)?
                .take()
                .ok_or(BrowserError)?;

            thread::spawn(move || {
                thread::sleep(Duration::from_millis(40));
                let address = address_of(&redirect_uri);
                let host = redirect_uri
                    .strip_prefix("http://")
                    .and_then(|rest| rest.split('/').next())
                    .unwrap_or_default();
                let request = format!(
                    "GET {CALLBACK_PATH}?state={state}&code={CODE_SENTINEL} HTTP/1.1\r\nHost: {host}\r\n\r\n"
                );
                let response = send(&address, &request);
                let _ = sender.send(response);
            });
            Ok(())
        }
    }

    fn config() -> ProviderConfig {
        ProviderConfig::placeholder(Provider::Google)
    }

    fn address_of(redirect_uri: &str) -> SocketAddr {
        let rest = redirect_uri.strip_prefix("http://").expect("http URI");
        let host = rest.split('/').next().expect("authority");
        host.parse().expect("socket address")
    }

    fn host_of(redirect_uri: &str) -> String {
        redirect_uri
            .strip_prefix("http://")
            .and_then(|rest| rest.split('/').next())
            .unwrap_or_default()
            .to_owned()
    }

    fn send(address: &SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(address).expect("connect to loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        let mut reader = &stream;
        reader.read_to_string(&mut response).unwrap();
        response
    }

    fn state_from(authorize_url: &str) -> String {
        Url::parse(authorize_url)
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.into_owned())
            .unwrap()
    }

    #[test]
    fn authorization_url_carries_pkce_state_and_scopes() {
        for (provider, extra) in [
            (Provider::Google, Some(("access_type", "offline"))),
            (Provider::Dropbox, Some(("token_access_type", "offline"))),
            (Provider::OneDrive, None),
        ] {
            let config = ProviderConfig::placeholder(provider);
            let pending =
                PendingAuthorization::start(&config, &NoopBrowser, Duration::from_millis(50))
                    .unwrap();
            let url = Url::parse(pending.authorize_url()).unwrap();
            let params = url.query_pairs().collect::<Vec<_>>();

            let get = |name: &str| {
                params
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.as_ref())
            };
            assert_eq!(get("response_type"), Some("code"), "{provider}");
            assert_eq!(get("client_id"), Some("olyvo-test-client-id"), "{provider}");
            assert_eq!(get("code_challenge_method"), Some("S256"), "{provider}");
            assert_eq!(get("code_challenge").map(str::len), Some(43), "{provider}");
            assert_eq!(get("state").map(str::len), Some(43), "{provider}");
            assert!(get("client_secret").is_none(), "{provider}");
            assert!(
                get("redirect_uri")
                    .unwrap()
                    .starts_with("http://127.0.0.1:"),
                "{provider}"
            );
            assert!(
                get("redirect_uri").unwrap().ends_with(CALLBACK_PATH),
                "{provider}"
            );
            if let Some((key, value)) = extra {
                assert_eq!(get(key), Some(value), "{provider}");
            }
            if provider == Provider::OneDrive {
                assert!(get("scope").unwrap().contains("offline_access"));
                assert!(get("access_type").is_none());
            }
        }
    }

    #[test]
    fn listener_binds_loopback_on_a_random_port() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_millis(50))
                .unwrap();
        let address = address_of(pending.redirect_uri());
        assert!(address.ip().is_loopback());
        assert_ne!(address.port(), 0);
        assert!(format!("{pending:?}").contains("127.0.0.1"));
        assert!(!format!("{pending:?}").contains(&state_from(pending.authorize_url())));
    }

    #[test]
    fn browser_failure_is_reported() {
        let error =
            PendingAuthorization::start(&config(), &FailingBrowser, Duration::from_millis(50))
                .unwrap_err();
        assert_eq!(error, OAuthError::BrowserUnavailable);
    }

    #[test]
    fn timeout_without_a_callback_is_an_explicit_error() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_millis(150))
                .unwrap();
        let started = Instant::now();
        assert_eq!(
            pending.wait().unwrap_err(),
            OAuthError::AuthorizationTimeout
        );
        assert!(started.elapsed() >= Duration::from_millis(140));
    }

    #[test]
    fn a_mismatched_state_is_rejected_and_the_flow_keeps_waiting() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_secs(2)).unwrap();
        let address = address_of(pending.redirect_uri());
        let host = host_of(pending.redirect_uri());
        let state = state_from(pending.authorize_url());

        let browser = thread::spawn(move || {
            let forged = format!(
                "GET {CALLBACK_PATH}?state={}&code=forged HTTP/1.1\r\nHost: {host}\r\n\r\n",
                "A".repeat(43)
            );
            let rejected = send(&address, &forged);
            assert!(rejected.starts_with("HTTP/1.1 400"), "{rejected}");
            assert!(rejected.contains("Sign-in response rejected"));
            thread::sleep(Duration::from_millis(30));
            let genuine = format!(
                "GET {CALLBACK_PATH}?state={state}&code={CODE_SENTINEL} HTTP/1.1\r\nHost: {host}\r\n\r\n"
            );
            send(&address, &genuine)
        });

        let completed = pending.wait().unwrap();
        assert_eq!(completed.code().expose(), CODE_SENTINEL);
        let response = browser.join().unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(
            response.contains("Content-Security-Policy: default-src 'none'"),
            "{response}"
        );
        assert!(!response.contains(CODE_SENTINEL));
    }

    #[test]
    fn only_a_mismatched_state_reports_state_mismatch_at_the_deadline() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_millis(250))
                .unwrap();
        let address = address_of(pending.redirect_uri());
        let host = host_of(pending.redirect_uri());
        let browser = thread::spawn(move || {
            let forged = format!(
                "GET {CALLBACK_PATH}?state={}&code=forged HTTP/1.1\r\nHost: {host}\r\n\r\n",
                "A".repeat(43)
            );
            send(&address, &forged)
        });
        assert_eq!(pending.wait().unwrap_err(), OAuthError::StateMismatch);
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 400"));
    }

    #[test]
    fn non_callback_paths_are_404_and_do_not_end_the_flow() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_secs(2)).unwrap();
        let address = address_of(pending.redirect_uri());
        let host = host_of(pending.redirect_uri());
        let state = state_from(pending.authorize_url());

        let browser = thread::spawn(move || {
            let favicon = format!("GET /favicon.ico HTTP/1.1\r\nHost: {host}\r\n\r\n");
            let not_found = send(&address, &favicon);
            assert!(not_found.starts_with("HTTP/1.1 404"), "{not_found}");
            thread::sleep(Duration::from_millis(30));
            let callback = format!(
                "GET {CALLBACK_PATH}?state={state}&code={CODE_SENTINEL} HTTP/1.1\r\nHost: {host}\r\n\r\n"
            );
            send(&address, &callback)
        });

        let completed = pending.wait().unwrap();
        assert_eq!(completed.code().expose(), CODE_SENTINEL);
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn a_foreign_host_header_is_rejected_dns_rebinding() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_secs(2)).unwrap();
        let address = address_of(pending.redirect_uri());
        let host = host_of(pending.redirect_uri());
        let state = state_from(pending.authorize_url());

        let browser = thread::spawn(move || {
            let rebound = format!(
                "GET {CALLBACK_PATH}?state={state}&code={CODE_SENTINEL} HTTP/1.1\r\nHost: attacker.example\r\n\r\n"
            );
            let rejected = send(&address, &rebound);
            assert!(rejected.starts_with("HTTP/1.1 400"), "{rejected}");
            thread::sleep(Duration::from_millis(30));
            let genuine = format!(
                "GET {CALLBACK_PATH}?state={state}&code={CODE_SENTINEL} HTTP/1.1\r\nHost: {host}\r\n\r\n"
            );
            send(&address, &genuine)
        });

        let completed = pending.wait().unwrap();
        assert_eq!(completed.code().expose(), CODE_SENTINEL);
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn a_denied_authorization_is_reported_as_denied() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_secs(2)).unwrap();
        let address = address_of(pending.redirect_uri());
        let host = host_of(pending.redirect_uri());
        let state = state_from(pending.authorize_url());
        let browser = thread::spawn(move || {
            let request = format!(
                "GET {CALLBACK_PATH}?state={state}&error=access_denied&error_description=details HTTP/1.1\r\nHost: {host}\r\n\r\n"
            );
            send(&address, &request)
        });

        let error = pending.wait().unwrap_err();
        assert_eq!(
            error,
            OAuthError::AuthorizationDenied {
                error: ProviderErrorCode::sanitize("access_denied"),
            }
        );
        assert!(!format!("{error:?}").contains("details"));
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn only_one_callback_is_accepted() {
        let (browser, responses, _) = CallbackBrowser::new();
        let pending =
            PendingAuthorization::start(&config(), &browser, Duration::from_secs(2)).unwrap();
        let address = address_of(pending.redirect_uri());
        let completed = pending.wait().unwrap();
        assert_eq!(completed.code().expose(), CODE_SENTINEL);
        assert!(
            responses
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .starts_with("HTTP/1.1 200")
        );

        thread::sleep(Duration::from_millis(100));
        assert!(
            TcpStream::connect(address).is_err(),
            "the one-shot listener must be closed after the callback"
        );
    }

    #[test]
    fn completed_authorization_debug_redacts_the_code_and_verifier() {
        let completed = CompletedAuthorization::new(
            Provider::Google,
            SecretString::from_static(CODE_SENTINEL),
            PkceVerifier::from_verifier(&"b".repeat(43)).unwrap(),
            "http://127.0.0.1:49152/callback".to_owned(),
        );
        let rendered = format!("{completed:?}");
        assert!(!rendered.contains(CODE_SENTINEL));
        assert!(rendered.contains("<redacted>"));
        assert!(rendered.contains("127.0.0.1:49152"));
    }

    #[test]
    fn a_fixed_loopback_port_is_honoured() {
        let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let pending = PendingAuthorization::start_with_port(
            &config(),
            &NoopBrowser,
            Duration::from_millis(50),
            port,
        )
        .unwrap();
        assert_eq!(address_of(pending.redirect_uri()).port(), port);
    }

    #[test]
    fn duplicate_callback_parameters_do_not_end_the_flow() {
        let pending =
            PendingAuthorization::start(&config(), &NoopBrowser, Duration::from_secs(2)).unwrap();
        let address = address_of(pending.redirect_uri());
        let host = host_of(pending.redirect_uri());
        let state = state_from(pending.authorize_url());

        let browser = thread::spawn(move || {
            let duplicated = format!(
                "GET {CALLBACK_PATH}?state={state}&state={state}&code=first HTTP/1.1\r\nHost: {host}\r\n\r\n"
            );
            let rejected = send(&address, &duplicated);
            assert!(rejected.starts_with("HTTP/1.1 400"), "{rejected}");
            thread::sleep(Duration::from_millis(30));
            let genuine = format!(
                "GET {CALLBACK_PATH}?state={state}&code={CODE_SENTINEL} HTTP/1.1\r\nHost: {host}\r\n\r\n"
            );
            send(&address, &genuine)
        });

        let completed = pending.wait().unwrap();
        assert_eq!(completed.code().expose(), CODE_SENTINEL);
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn the_full_loopback_and_exchange_flow_uses_the_same_pkce_secrets() {
        #[derive(Clone, Default)]
        struct MockTransport {
            shared: Arc<Mutex<MockState>>,
        }

        #[derive(Default)]
        struct MockState {
            responses: VecDeque<Result<HttpResponse, TransportError>>,
            form: Vec<(String, String)>,
        }

        impl HttpTransport for MockTransport {
            fn post_form(
                &self,
                _url: &str,
                form: &[(&str, &str)],
                _bearer: Option<&str>,
            ) -> Result<HttpResponse, TransportError> {
                let mut state = self.shared.lock().unwrap();
                state.form = form
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                    .collect();
                state.responses.pop_front().expect("response queued")
            }
        }

        let transport = MockTransport::default();
        transport
            .shared
            .lock()
            .unwrap()
            .responses
            .push_back(Ok(HttpResponse::new(
                200,
                format!(
                    r#"{{"access_token":"{ACCESS_SENTINEL}","token_type":"Bearer","expires_in":3600}}"#
                ),
            )));
        let (browser, responses, authorize_url) = CallbackBrowser::new();
        let client = OAuthClient::new(transport.clone());

        let grant = client
            .authorize_with_timeout(&config(), &browser, Duration::from_secs(2))
            .unwrap();
        assert_eq!(grant.provider(), Provider::Google);
        assert!(grant.refresh_token().is_none());

        let page = responses.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(!page.contains(CODE_SENTINEL));

        let form = transport.shared.lock().unwrap().form.clone();
        let value = |key: &str| {
            form.iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value("grant_type"), Some("authorization_code"));
        assert_eq!(value("code"), Some(CODE_SENTINEL));
        assert_eq!(value("code_verifier").map(str::len), Some(43));
        assert_eq!(value("client_id"), Some("olyvo-test-client-id"));
        assert!(
            value("redirect_uri")
                .unwrap()
                .starts_with("http://127.0.0.1:")
        );

        // The challenge that went to the browser is the S256 of the verifier
        // that went to the token endpoint: one flow, one verifier.
        let verifier = value("code_verifier").unwrap();
        let url = authorize_url.lock().unwrap().clone().unwrap();
        let challenge = Url::parse(&url)
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == "code_challenge")
            .map(|(_, value)| value.into_owned())
            .unwrap();
        assert_eq!(crate::s256_challenge(verifier), challenge);
    }
}

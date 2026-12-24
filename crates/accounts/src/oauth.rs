//! OAuth2 sign-in for Gmail and Microsoft, using the "installed app" flow:
//! open the browser, catch the redirect on a local port, swap the code for tokens.
//!
//! Rustle has no client ids of its own, not in the source and not in a release:
//! every user registers Rustle with Google and Microsoft themselves and puts the
//! ids in `oauth_clients.toml` in the config folder, from Settings or by hand
//! (see `docs/oauth-setup.md`).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oauth2::basic::BasicClient;
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, PkceCodeChallenge, RedirectUrl, RefreshToken, Scope,
    TokenResponse, TokenUrl,
};
use rustle_domain::Provider;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tracing::{debug, info, instrument, warn};

#[derive(Debug, thiserror::Error)]
pub enum OAuthError {
    #[error("no OAuth client configured for {0}; add it to oauth_clients.toml")]
    NotConfigured(&'static str),
    #[error("could not read oauth_clients.toml: {0}")]
    Config(String),
    #[error("provider {0:?} does not use OAuth")]
    NotOAuth(Provider),
    #[error("local redirect listener: {0}")]
    Listener(#[from] std::io::Error),
    #[error("could not open the browser for sign-in: {0}")]
    Browser(String),
    #[error("sign-in timed out")]
    Timeout,
    #[error("bad redirect: {0}")]
    BadRedirect(String),
    #[error("sign-in was refused: {0}")]
    Denied(String),
    #[error("token request failed: {0}")]
    Token(String),
    /// The provider no longer accepts the stored sign-in (expired, withdrawn or
    /// password changed). Only signing in again fixes it.
    #[error("the sign-in has expired; sign in again ({0})")]
    Expired(String),
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ClientConfig {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

impl Drop for ClientConfig {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        if let Some(secret) = &mut self.client_secret {
            secret.zeroize();
        }
    }
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "[hidden]"))
            .finish()
    }
}

/// Contents of `oauth_clients.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct OAuthClients {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google: Option<ClientConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microsoft: Option<ClientConfig>,
}

/// Where the file is wrong, without quoting it: toml's own text repeats the bad line, and
/// that line can hold the client secret. The error is logged and goes in the support bundle.
fn toml_problem(text: &str, e: &toml::de::Error) -> String {
    // Names one of Rustle's own fields; every other message can quote the file.
    let what = if e.message().starts_with("missing field `") {
        e.message()
    } else {
        "it is not written right; each value goes between quotes, like client_id = \"...\""
    };
    match e.span() {
        Some(span) => {
            let line = text.bytes().take(span.start).filter(|b| *b == b'\n').count() + 1;
            format!("line {line}: {what}")
        }
        None => what.to_owned(),
    }
}

/// The first lines of an `oauth_clients.toml` that Rustle writes.
const FILE_HEADER: &str = "# Your own Gmail and Outlook sign-in ids. Settings > Accounts and folders writes this file;\n\
                           # changing it by hand works too. How to get the ids: docs/oauth-setup.md.\n\n";

impl OAuthClients {
    /// Missing file means "nothing configured", not an error.
    pub fn load(path: &Path) -> Result<Self, OAuthError> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let text = zeroize::Zeroizing::new(text);
                Self::parse(&text)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(OAuthError::Config(e.to_string())),
        }
    }

    pub fn parse(text: &str) -> Result<Self, OAuthError> {
        toml::from_str(text).map_err(|e| OAuthError::Config(toml_problem(text, &e)))
    }

    /// Write the ids to `path`: first to a fresh private `.part` file next to it, then
    /// over the old file, so a crash halfway never leaves half a file. Makes the folder if needed.
    pub fn save(&self, path: &Path) -> Result<(), OAuthError> {
        use std::io::Write;
        static NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let text = zeroize::Zeroizing::new(toml::to_string(self).map_err(|e| OAuthError::Config(e.to_string()))?);
        let io = |e: std::io::Error| OAuthError::Config(e.to_string());
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let pid = std::process::id();
        let (part, mut file) = loop {
            let n = NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut candidate = path.as_os_str().to_owned();
            candidate.push(format!(".{pid}-{n}.part"));
            let candidate = PathBuf::from(candidate);
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            match opts.open(&candidate) {
                Ok(f) => break (candidate, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io(e)),
            }
        };
        let payload = zeroize::Zeroizing::new(format!("{FILE_HEADER}{}", text.as_str()));
        let write_result = file.write_all(payload.as_bytes()).and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&part);
            return Err(io(e));
        }
        if let Err(e) = std::fs::rename(&part, path) {
            let _ = std::fs::remove_file(&part);
            return Err(io(e));
        }
        info!(google = self.google.is_some(), microsoft = self.microsoft.is_some(), "own sign-in ids saved");
        Ok(())
    }

    pub fn provider(&self, provider: Provider) -> Result<OAuthProvider, OAuthError> {
        match provider {
            Provider::Gmail => {
                let c = self.google.clone().ok_or(OAuthError::NotConfigured("Gmail"))?;
                Ok(OAuthProvider::google(c))
            }
            Provider::Microsoft => {
                let c = self.microsoft.clone().ok_or(OAuthError::NotConfigured("Microsoft"))?;
                Ok(OAuthProvider::microsoft(c))
            }
            other => Err(OAuthError::NotOAuth(other)),
        }
    }
}

/// Where the client ids come from. The app reads the file again at each sign-in and
/// token refresh, so ids saved in Settings count at once, without a restart.
#[derive(Debug, Clone)]
pub enum OAuthSource {
    Fixed(OAuthClients),
    File(PathBuf),
}

impl OAuthSource {
    pub fn clients(&self) -> Result<OAuthClients, OAuthError> {
        match self {
            Self::Fixed(clients) => Ok(clients.clone()),
            Self::File(path) => OAuthClients::load(path),
        }
    }

    /// The file the ids are read from, to point the user at it.
    pub fn file(&self) -> Option<&Path> {
        match self {
            Self::Fixed(_) => None,
            Self::File(path) => Some(path),
        }
    }
}

impl From<OAuthClients> for OAuthSource {
    fn from(clients: OAuthClients) -> Self {
        Self::Fixed(clients)
    }
}

#[derive(Debug, Clone)]
pub struct OAuthProvider {
    pub name: &'static str,
    pub auth_url: String,
    pub token_url: String,
    /// Asked for in the browser: everything the user agrees to at once.
    pub scopes: Vec<String>,
    /// The mail token's scopes, when `scopes` spans more than one service
    /// (Microsoft issues one token per service). Empty: no scope is sent.
    pub mail_scopes: Vec<String>,
    /// Scopes for a separate calendar token. Empty: the mail token works for calendars too.
    pub calendar_scopes: Vec<String>,
    pub client: ClientConfig,
    /// Host used in the redirect URL. Must match what is registered with the provider.
    pub redirect_host: &'static str,
    pub extra_auth_params: Vec<(&'static str, &'static str)>,
}

impl OAuthProvider {
    pub fn google(client: ClientConfig) -> Self {
        Self {
            name: "Google",
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            scopes: vec![
                "https://mail.google.com/".into(),
                // Calendars over CalDAV.
                "https://www.googleapis.com/auth/calendar".into(),
                // Contacts for address suggestions, read-only (People API).
                "https://www.googleapis.com/auth/contacts.readonly".into(),
                "https://www.googleapis.com/auth/contacts.other.readonly".into(),
            ],
            mail_scopes: Vec::new(),
            calendar_scopes: Vec::new(),
            client,
            redirect_host: "127.0.0.1",
            // Without these Google does not hand out a refresh token.
            extra_auth_params: vec![("access_type", "offline"), ("prompt", "consent")],
        }
    }

    pub fn microsoft(client: ClientConfig) -> Self {
        let mut scopes: Vec<String> = Vec::new();
        for s in MS_MAIL_SCOPES.iter().chain(MS_GRAPH_SCOPES.iter()) {
            if !scopes.iter().any(|existing| existing == s) {
                scopes.push((*s).to_string());
            }
        }
        Self {
            name: "Microsoft",
            auth_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
            token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
            scopes,
            mail_scopes: MS_MAIL_SCOPES.iter().map(|s| s.to_string()).collect(),
            calendar_scopes: MS_GRAPH_SCOPES.iter().map(|s| s.to_string()).collect(),
            client,
            redirect_host: "localhost",
            extra_auth_params: vec![("prompt", "select_account")],
        }
    }
}

const MS_MAIL_SCOPES: &[&str] =
    &["https://outlook.office.com/IMAP.AccessAsUser.All", "https://outlook.office.com/SMTP.Send", "offline_access"];
/// Microsoft Graph, for calendars (and contacts later). Agreed to at sign-in,
/// so no second browser trip is needed.
const MS_GRAPH_SCOPES: &[&str] = &[
    "https://graph.microsoft.com/Calendars.ReadWrite",
    "https://graph.microsoft.com/Contacts.ReadWrite",
    "offline_access",
];

#[derive(Clone)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<Instant>,
}

impl Drop for TokenSet {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.access_token.zeroize();
        if let Some(rt) = &mut self.refresh_token {
            rt.zeroize();
        }
    }
}

/// Never shows the tokens, so a `?tokens` in a log line cannot leak them.
impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"[hidden]")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "[hidden]"))
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl TokenSet {
    /// True if the token is expired or will be within a minute.
    pub fn is_expired(&self) -> bool {
        self.expires_at.is_some_and(|t| Instant::now() + Duration::from_secs(60) >= t)
    }
}

fn http_client() -> Result<&'static oauth2::reqwest::Client, OAuthError> {
    static CLIENT: std::sync::OnceLock<oauth2::reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let built = oauth2::reqwest::ClientBuilder::new()
        .timeout(Duration::from_secs(30))
        .no_proxy()
        .redirect(oauth2::reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| OAuthError::Token(e.to_string()))?;
    Ok(CLIENT.get_or_init(|| built))
}

fn to_token_set<T: TokenResponse>(t: &T) -> TokenSet {
    TokenSet {
        access_token: t.access_token().secret().clone(),
        refresh_token: t.refresh_token().map(|r| r.secret().clone()),
        expires_at: t.expires_in().map(|d| Instant::now() + d),
    }
}

/// Bind IPv4 loopback on an ephemeral port and (when `dual_stack` is true) IPv6 loopback on
/// the same port, retrying if another process holds the IPv6 side of that ephemeral port.
async fn bind_redirect_listeners(dual_stack: bool) -> std::io::Result<(TcpListener, Option<TcpListener>, u16)> {
    for attempt in 0..8 {
        let listener_v4 = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener_v4.local_addr()?.port();
        if !dual_stack {
            return Ok((listener_v4, None, port));
        }
        match TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port)).await {
            Ok(listener_v6) => return Ok((listener_v4, Some(listener_v6), port)),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && attempt < 7 => continue,
            Err(_) => return Ok((listener_v4, None, port)),
        }
    }
    let listener_v4 = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener_v4.local_addr()?.port();
    Ok((listener_v4, None, port))
}

/// Shows a web page to the user. The error says why that did not work.
pub type OpenBrowser = std::sync::Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// The computer's own browser.
pub fn system_browser() -> OpenBrowser {
    // Not `open::that`: on Windows it starts powershell.exe by name, and Windows looks
    // for that next to rustle.exe first (often Downloads, where attachments land).
    std::sync::Arc::new(|url| open::that_detached(url).map_err(|e| e.to_string()))
}

/// Run the full browser sign-in. `login_hint` pre-fills the email on the provider's page.
#[instrument(skip_all, fields(provider = p.name))]
pub async fn authorize_interactive(
    p: &OAuthProvider,
    login_hint: &str,
    browser: &OpenBrowser,
) -> Result<TokenSet, OAuthError> {
    // When `redirect_host` is `localhost`, some browsers resolve `::1` before `127.0.0.1`.
    let (listener_v4, listener_v6, port) = bind_redirect_listeners(p.redirect_host == "localhost").await?;
    let redirect = format!("http://{}:{}", p.redirect_host, port);
    debug!(%redirect, ipv6 = listener_v6.is_some(), "listening for OAuth redirect");

    let mut client = BasicClient::new(ClientId::new(p.client.client_id.clone()))
        .set_auth_uri(AuthUrl::new(p.auth_url.clone()).map_err(|e| OAuthError::Config(e.to_string()))?)
        .set_token_uri(TokenUrl::new(p.token_url.clone()).map_err(|e| OAuthError::Config(e.to_string()))?)
        .set_redirect_uri(RedirectUrl::new(redirect).map_err(|e| OAuthError::Config(e.to_string()))?);
    if let Some(secret) = &p.client.client_secret {
        client = client.set_client_secret(ClientSecret::new(secret.clone()));
    }

    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut req = client
        .authorize_url(CsrfToken::new_random)
        .add_scopes(p.scopes.iter().cloned().map(Scope::new))
        .set_pkce_challenge(challenge)
        .add_extra_param("login_hint", login_hint);
    for (k, v) in &p.extra_auth_params {
        req = req.add_extra_param(*k, *v);
    }
    let (url, csrf) = req.url();

    info!("opening browser for sign-in");
    if let Err(e) = browser(url.as_str()) {
        warn!(error = %e, provider = p.name, "could not open browser for sign-in");
        return Err(OAuthError::Browser(e));
    }

    let (code, _) = tokio::time::timeout(
        Duration::from_secs(300),
        wait_for_redirect_listeners(&listener_v4, listener_v6.as_ref(), csrf.secret(), REQUEST_LINE_TIMEOUT),
    )
    .await
    .map_err(|_| OAuthError::Timeout)??;
    let code = zeroize::Zeroizing::new(code);

    let mut exchange = client.exchange_code(AuthorizationCode::new(code.to_string())).set_pkce_verifier(verifier);
    if !p.mail_scopes.is_empty() {
        // Microsoft hands out one token per service: ask for the mail one.
        exchange = exchange.add_extra_param("scope", p.mail_scopes.join(" "));
    }
    let token =
        exchange.request_async(http_client()?).await.map_err(|e| OAuthError::Token(describe_token_error(&e)))?;
    info!(has_refresh = token.refresh_token().is_some(), "signed in");
    Ok(to_token_set(&token))
}

/// Get a fresh access token from a refresh token.
pub async fn refresh(p: &OAuthProvider, refresh_token: &str) -> Result<TokenSet, OAuthError> {
    refresh_with(p, refresh_token, &p.mail_scopes).await
}

/// Get a fresh access token for these scopes (empty: the ones from sign-in).
#[instrument(skip_all, fields(provider = p.name))]
pub async fn refresh_with(p: &OAuthProvider, refresh_token: &str, scopes: &[String]) -> Result<TokenSet, OAuthError> {
    let mut client = BasicClient::new(ClientId::new(p.client.client_id.clone()))
        .set_token_uri(TokenUrl::new(p.token_url.clone()).map_err(|e| OAuthError::Config(e.to_string()))?);
    if let Some(secret) = &p.client.client_secret {
        client = client.set_client_secret(ClientSecret::new(secret.clone()));
    }
    let token = client
        .exchange_refresh_token(&RefreshToken::new(refresh_token.to_string()))
        .add_scopes(scopes.iter().cloned().map(Scope::new))
        .request_async(http_client()?)
        .await
        .map_err(|e| {
            let text = describe_token_error(&e);
            match &e {
                oauth2::RequestTokenError::ServerResponse(r)
                    if matches!(r.error(), oauth2::basic::BasicErrorResponseType::InvalidGrant) =>
                {
                    OAuthError::Expired(text)
                }
                _ => OAuthError::Token(text),
            }
        })?;
    debug!("access token refreshed");
    Ok(to_token_set(&token))
}

fn describe_token_error<RE, T>(e: &oauth2::RequestTokenError<RE, T>) -> String
where
    RE: std::error::Error + 'static,
    T: oauth2::ErrorResponse + 'static,
    oauth2::RequestTokenError<RE, T>: std::error::Error,
{
    // serde's message quotes values out of the answer, and a token answer holds tokens.
    if matches!(e, oauth2::RequestTokenError::Parse(..)) {
        return "the sign-in server sent an answer Rustle cannot read".into();
    }
    let mut s = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(inner) = src {
        s.push_str(": ");
        s.push_str(&inner.to_string());
        src = inner.source();
    }
    s
}

/// How long one browser connection gets for its whole request/response cycle.
const REQUEST_LINE_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest request line read from a connection.
const MAX_REQUEST_LINE: u64 = 8 * 1024;
/// Maximum concurrent loopback sockets handled while waiting for the real OAuth redirect
/// (so browser speculative preconnects never block the actual callback).
const MAX_CONCURRENT_REDIRECTS: usize = 8;

#[cfg(test)]
async fn wait_for_redirect_with(
    listener: &TcpListener,
    state: &str,
    per_connection: Duration,
) -> Result<(String, String), OAuthError> {
    wait_for_redirect_listeners(listener, None, state, per_connection).await
}

async fn accept_either(v4: &TcpListener, v6: Option<&TcpListener>) -> std::io::Result<tokio::net::TcpStream> {
    match v6 {
        Some(v6) => tokio::select! {
            res = v4.accept() => res.map(|(s, _)| s),
            res = v6.accept() => res.map(|(s, _)| s),
        },
        None => v4.accept().await.map(|(s, _)| s),
    }
}

async fn handle_redirect_stream(
    mut stream: tokio::net::TcpStream,
    state: String,
    per_connection: Duration,
) -> Option<Result<(String, String), OAuthError>> {
    let deadline = tokio::time::Instant::now() + per_connection;
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    let mut limited = tokio::io::AsyncReadExt::take(&mut reader, MAX_REQUEST_LINE);
    match tokio::time::timeout_at(deadline, limited.read_line(&mut line)).await {
        Ok(Ok(0)) => {
            debug!("redirect connection closed without data; waiting for the next one");
            return None;
        }
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            debug!(error = %e, "redirect connection dropped; waiting for the next one");
            return None;
        }
        Err(_) => {
            debug!("redirect connection sent nothing; waiting for the next one");
            return None;
        }
    }
    let mut header_bytes = 0usize;
    for _ in 0..64 {
        let mut hdr = String::new();
        let mut hdr_reader = tokio::io::AsyncReadExt::take(&mut reader, 4096);
        match tokio::time::timeout_at(deadline, hdr_reader.read_line(&mut hdr)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                header_bytes += n;
                if hdr == "\r\n" || hdr == "\n" || header_bytes >= 16 * 1024 {
                    break;
                }
            }
            Ok(Err(_)) | Err(_) => break,
        }
    }

    let result = match parse_redirect(&line) {
        Err(OAuthError::BadRedirect(why)) => Err(OAuthError::BadRedirect(why)),
        _ if redirect_state(&line).as_deref() != Some(state.as_str()) => {
            debug!("redirect without our state; waiting for the real one");
            Err(OAuthError::BadRedirect("state mismatch".into()))
        }
        other => other,
    };
    let body = match &result {
        Ok(_) => "Sign-in response received. Return to Rustle to see whether sign-in succeeds.",
        Err(OAuthError::BadRedirect(_)) => "Waiting for sign-in...",
        Err(_) => "Sign-in did not work. Go back to Rustle: it says what went wrong and what to change.",
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = tokio::time::timeout_at(deadline, async {
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;
        let _ = stream.shutdown().await;
    })
    .await;
    match result {
        Err(OAuthError::BadRedirect(_)) => None,
        other => Some(other),
    }
}

/// Wait for the browser to come back with our `state`. Requests without it (a
/// favicon, or a web page or program on this computer guessing the port) get
/// "waiting" and are otherwise ignored, so they cannot end or spoil the sign-in.
/// Accepts up to [`MAX_CONCURRENT_REDIRECTS`] sockets concurrently so a browser
/// speculative preconnect cannot stall the real callback.
async fn wait_for_redirect_listeners(
    listener_v4: &TcpListener,
    listener_v6: Option<&TcpListener>,
    state: &str,
    per_connection: Duration,
) -> Result<(String, String), OAuthError> {
    let mut in_flight: tokio::task::JoinSet<Option<Result<(String, String), OAuthError>>> = tokio::task::JoinSet::new();
    loop {
        if in_flight.len() >= MAX_CONCURRENT_REDIRECTS {
            if let Some(Ok(Some(done))) = in_flight.join_next().await {
                in_flight.abort_all();
                return done;
            }
            continue;
        }
        tokio::select! {
            accepted = accept_either(listener_v4, listener_v6) => {
                let stream = accepted?;
                let state = state.to_string();
                in_flight.spawn(handle_redirect_stream(stream, state, per_connection));
            }
            Some(joined) = in_flight.join_next(), if !in_flight.is_empty() => {
                if let Ok(Some(done)) = joined {
                    in_flight.abort_all();
                    return done;
                }
            }
        }
    }
}

/// The query of a request line like `GET /?code=..&state=.. HTTP/1.1`.
fn redirect_url(request_line: &str) -> Result<url::Url, OAuthError> {
    let target =
        request_line.split_whitespace().nth(1).ok_or_else(|| OAuthError::BadRedirect("no request line".into()))?;
    url::Url::parse(&format!("http://localhost{target}")).map_err(|e| OAuthError::BadRedirect(e.to_string()))
}

fn redirect_state(request_line: &str) -> Option<String> {
    let url = redirect_url(request_line).ok()?;
    url.query_pairs().find(|(key, _)| key == "state").map(|(_, v)| v.into_owned())
}

/// Pull `code` and `state` out of a request line like `GET /?code=..&state=.. HTTP/1.1`.
/// A provider's error text is cut short: it is shown to the user.
pub fn parse_redirect(request_line: &str) -> Result<(String, String), OAuthError> {
    let url = redirect_url(request_line)?;
    let get = |k: &str| url.query_pairs().find(|(key, _)| key == k).map(|(_, v)| v.into_owned());
    if let Some(err) = get("error") {
        let desc = get("error_description").unwrap_or_default();
        let text: String = format!("{err} {desc}").trim().chars().filter(|c| !c.is_control()).take(200).collect();
        return Err(OAuthError::Denied(format!("the provider said: {text}")));
    }
    match (get("code"), get("state")) {
        (Some(code), Some(state)) => Ok((code, state)),
        _ => Err(OAuthError::BadRedirect(format!("no code in {}", url.path()))),
    }
}

/// The SASL XOAUTH2 string used by both IMAP and SMTP (before base64).
pub fn xoauth2_string(user: &str, access_token: &str) -> zeroize::Zeroizing<String> {
    zeroize::Zeroizing::new(format!("user={user}\x01auth=Bearer {access_token}\x01\x01"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Security review: TokenSet printed both tokens with `{:?}`.
    #[test]
    fn tokens_never_show_in_debug_output() {
        let secret = format!("tok{}", std::process::id());
        let t = TokenSet { access_token: secret.clone(), refresh_token: Some(secret.clone()), expires_at: None };
        let shown = format!("{t:?}");
        assert!(!shown.contains(&secret), "{shown}");
        assert!(shown.contains("[hidden]"));
    }

    #[test]
    fn parses_good_redirect() {
        let (code, state) = parse_redirect("GET /?code=abc%2F1&state=xyz HTTP/1.1\r\n").unwrap();
        assert_eq!(code, "abc/1");
        assert_eq!(state, "xyz");
    }

    #[test]
    fn favicon_request_is_bad_redirect_not_failure() {
        assert!(matches!(parse_redirect("GET /favicon.ico HTTP/1.1"), Err(OAuthError::BadRedirect(_))));
    }

    #[test]
    fn provider_error_is_denied() {
        let r = parse_redirect("GET /?error=access_denied&error_description=nope HTTP/1.1");
        assert!(matches!(r, Err(OAuthError::Denied(m)) if m == "the provider said: access_denied nope"));
    }

    /// Review finding: a browser's spare connection (opened, nothing sent) blocked
    /// the listener, so the real redirect was never read and sign-in timed out.
    #[tokio::test]
    async fn an_idle_connection_does_not_block_the_redirect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _idle = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut real = tokio::net::TcpStream::connect(addr).await.unwrap();
        real.write_all(b"GET /?code=abc&state=xyz HTTP/1.1\r\nhost: localhost\r\n\r\n").await.unwrap();

        let got = tokio::time::timeout(
            Duration::from_secs(10),
            wait_for_redirect_with(&listener, "xyz", Duration::from_millis(200)),
        )
        .await
        .expect("the idle connection blocked the listener")
        .unwrap();
        assert_eq!(got, ("abc".to_string(), "xyz".to_string()));
        let mut reply = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut real, &mut reply).await.unwrap();
        assert!(reply.contains("Return to Rustle"));
        assert!(!reply.contains("Signed in."));
    }

    /// Security review finding 10: any web page or program on this computer could
    /// send `/?error=x` (or a wrong state) to the port and end the sign-in.
    #[tokio::test]
    async fn requests_without_our_state_do_not_end_the_sign_in() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let waiting =
            tokio::spawn(async move { wait_for_redirect_with(&listener, "ours", Duration::from_millis(500)).await });
        for request in [
            "GET /?error=access_denied&error_description=Call%20us HTTP/1.1\r\n\r\n".to_string(),
            "GET /?code=stolen&state=theirs HTTP/1.1\r\n\r\n".to_string(),
            format!("GET /?{} HTTP/1.1\r\n\r\n", "a".repeat(100_000)),
            "GET /?code=good&state=ours HTTP/1.1\r\n\r\n".to_string(),
        ] {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            let _ = s.write_all(request.as_bytes()).await;
            let mut answer = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut s, &mut answer).await;
        }
        let got = tokio::time::timeout(Duration::from_secs(10), waiting).await.unwrap().unwrap().unwrap();
        assert_eq!(got.0, "good");
    }

    #[tokio::test]
    async fn a_refusal_with_our_state_ends_the_sign_in() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let waiting =
            tokio::spawn(async move { wait_for_redirect_with(&listener, "ours", Duration::from_millis(500)).await });
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /?error=access_denied&state=ours HTTP/1.1\r\n\r\n").await.unwrap();
        let got = tokio::time::timeout(Duration::from_secs(10), waiting).await.unwrap().unwrap();
        assert!(matches!(got, Err(OAuthError::Denied(_))), "{got:?}");
    }

    /// A token endpoint on a local port that answers every request the same way.
    async fn token_endpoint(status: &'static str, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let mut reader = BufReader::new(&mut stream);
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut form = vec![0u8; length];
                let _ = tokio::io::AsyncReadExt::read_exact(&mut reader, &mut form).await;
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        url
    }

    async fn test_provider(status: &'static str, body: &'static str) -> OAuthProvider {
        let clients = OAuthClients::parse("[google]\nclient_id = \"g\"\n").unwrap();
        let mut p = clients.provider(Provider::Gmail).unwrap();
        p.token_url = token_endpoint(status, body).await;
        p
    }

    /// Review finding: a refresh token that the provider no longer accepts (Google
    /// test apps: after 7 days) gave a vague error instead of "sign in again".
    #[tokio::test]
    async fn a_refused_refresh_token_means_sign_in_again() {
        let p = test_provider(
            "400 Bad Request",
            r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
        )
        .await;
        let err = refresh(&p, "old-refresh-token").await.unwrap_err();
        assert!(matches!(err, OAuthError::Expired(_)), "{err}");
        assert!(!err.to_string().contains("old-refresh-token"));
    }

    #[tokio::test]
    async fn other_token_errors_are_not_a_reason_to_sign_in_again() {
        let p = test_provider("400 Bad Request", r#"{"error":"invalid_client"}"#).await;
        assert!(matches!(refresh(&p, "rt").await.unwrap_err(), OAuthError::Token(_)));

        let p = test_provider("503 Service Unavailable", "{}").await;
        assert!(matches!(refresh(&p, "rt").await.unwrap_err(), OAuthError::Token(_)));
    }

    /// SEC-1: serde's message quotes a value of the wrong kind out of the token answer.
    #[tokio::test]
    async fn an_unreadable_token_answer_is_not_repeated() {
        let p = test_provider(
            "200 OK",
            r#"{"access_token":"a","token_type":"Bearer","expires_in":"jan.peeters-Sup3rS3cret"}"#,
        )
        .await;
        let err = refresh(&p, "rt").await.unwrap_err();
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains("Sup3r"), "{shown}");
        assert!(shown.contains("cannot read"), "{shown}");
    }

    #[tokio::test]
    async fn a_good_refresh_returns_the_new_token() {
        let p = test_provider("200 OK", r#"{"access_token":"new","token_type":"Bearer","expires_in":3600}"#).await;
        let t = refresh(&p, "rt").await.unwrap();
        assert_eq!(t.access_token, "new");
    }

    #[test]
    fn xoauth2_format() {
        assert_eq!(xoauth2_string("a@b.c", "tok").as_str(), "user=a@b.c\x01auth=Bearer tok\x01\x01");
    }

    #[tokio::test]
    async fn concurrent_preconnect_does_not_stall_real_redirect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let wait = tokio::spawn(async move {
            // Long per-connection timeout: if handled serially, the idle socket would stall the test.
            wait_for_redirect_with(&listener, "okstate", Duration::from_secs(10)).await
        });
        // Hold an idle preconnect socket open without sending any bytes.
        let _idle = tokio::net::TcpStream::connect(addr).await.unwrap();
        // Send the real redirect on a second socket right away.
        let mut real = tokio::net::TcpStream::connect(addr).await.unwrap();
        real.write_all(b"GET /?code=abc123&state=okstate HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
        let res = tokio::time::timeout(Duration::from_secs(2), wait).await.unwrap().unwrap().unwrap();
        assert_eq!(res, ("abc123".into(), "okstate".into()));
    }

    #[test]
    fn clients_config_parses_and_missing_file_is_empty() {
        let c =
            OAuthClients::parse("[google]\nclient_id = \"g\"\nclient_secret = \"s\"\n[microsoft]\nclient_id = \"m\"\n")
                .unwrap();
        assert_eq!(c.provider(Provider::Gmail).unwrap().client.client_secret.as_deref(), Some("s"));
        assert!(c.provider(Provider::Microsoft).unwrap().client.client_secret.is_none());
        assert!(matches!(c.provider(Provider::Telenet), Err(OAuthError::NotOAuth(_))));

        let dir = tempfile::tempdir().unwrap();
        let empty = OAuthClients::load(&dir.path().join("missing.toml")).unwrap();
        assert!(matches!(empty.provider(Provider::Gmail), Err(OAuthError::NotConfigured(_))));
    }

    #[test]
    fn saved_ids_read_back_the_same_and_empty_ones_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join("oauth_clients.toml");
        let clients = OAuthClients {
            google: Some(ClientConfig {
                client_id: "1-a.apps.googleusercontent.com".into(),
                client_secret: Some("s".into()),
            }),
            microsoft: None,
        };
        clients.save(&path).unwrap();
        assert_eq!(OAuthClients::load(&path).unwrap(), clients);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Your own Gmail and Outlook sign-in ids."), "{text}");
        assert!(!text.contains("microsoft"), "{text}");
        assert!(!path.with_extension("toml.part").exists());

        OAuthClients::default().save(&path).unwrap();
        assert_eq!(OAuthClients::load(&path).unwrap(), OAuthClients::default());
    }

    /// Jeroen, 17 Dec 2026: other users must not sign in through his app registrations.
    /// No ids come with Rustle: with no file, Gmail and Outlook are not set up.
    #[test]
    fn no_ids_come_with_rustle() {
        let dir = tempfile::tempdir().unwrap();
        let source = OAuthSource::File(dir.path().join("oauth_clients.toml"));
        let clients = source.clients().unwrap();
        assert!(matches!(clients.provider(Provider::Gmail), Err(OAuthError::NotConfigured(_))));
        assert!(matches!(clients.provider(Provider::Microsoft), Err(OAuthError::NotConfigured(_))));
    }

    #[test]
    fn a_file_source_sees_a_change_without_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oauth_clients.toml");
        let source = OAuthSource::File(path.clone());
        assert!(source.clients().unwrap().microsoft.is_none());
        std::fs::write(&path, "[microsoft]\nclient_id = \"m\"\n").unwrap();
        assert_eq!(source.clients().unwrap().microsoft.unwrap().client_id, "m");
        assert_eq!(source.file(), Some(path.as_path()));
    }

    #[test]
    fn microsoft_asks_once_but_gets_one_token_per_service() {
        let ms = OAuthProvider::microsoft(ClientConfig { client_id: "m".into(), client_secret: None });
        assert!(ms.scopes.iter().any(|s| s.contains("IMAP")) && ms.scopes.iter().any(|s| s.contains("graph")));
        assert_eq!(ms.scopes.iter().filter(|s| s.as_str() == "offline_access").count(), 1);
        assert!(ms.mail_scopes.iter().all(|s| !s.contains("graph.microsoft.com")));
        assert!(ms.calendar_scopes.iter().all(|s| !s.contains("outlook.office.com")));
        assert!(ms.calendar_scopes.iter().any(|s| s.ends_with("Calendars.ReadWrite")));
        let g = OAuthProvider::google(ClientConfig { client_id: "g".into(), client_secret: None });
        assert!(g.calendar_scopes.is_empty(), "Google's one token covers mail and calendar");
        assert!(g.scopes.iter().any(|s| s.ends_with("/auth/calendar")));
        assert!(g.scopes.iter().any(|s| s.ends_with("/auth/contacts.readonly")));
    }

    /// SEC-2: toml's own message quotes the bad line, and the error is logged.
    #[test]
    fn a_typo_in_the_clients_file_keeps_the_secret_out_of_the_error() {
        let secret = "GOCSPX-Sup3rS3cretValue";
        let head = "[google]\nclient_id = \"123-abc.apps.googleusercontent.com\"\n";
        let broken = [
            format!("{head}client_secret = {secret}\n"),
            format!("{head}client_secret = \"{secret}\n"),
            format!("{head}client_secret {secret}\n"),
            // A value of the wrong kind is quoted by the message itself.
            format!("google = \"{secret}\"\n"),
        ];
        for text in broken {
            let error = OAuthClients::parse(&text).unwrap_err();
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains("Sup3r"), "{shown}");
            let line = if text.starts_with("google") { "line 1" } else { "line 3" };
            assert!(shown.contains(line), "says where to look: {shown}");
        }
        let error = OAuthClients::parse("[google]\n").unwrap_err().to_string();
        assert!(error.contains("missing field `client_id`"), "{error}");
    }

    #[test]
    fn client_config_debug_hides_secret() {
        let cfg = ClientConfig { client_id: "id".into(), client_secret: Some("super-secret".into()) };
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("super-secret"), "{shown}");
        assert!(shown.contains("[hidden]"), "{shown}");
    }

    #[test]
    fn token_expiry() {
        let mut t = TokenSet { access_token: "a".into(), refresh_token: None, expires_at: None };
        assert!(!t.is_expired());
        t.expires_at = Some(Instant::now() + Duration::from_secs(30));
        assert!(t.is_expired());
    }
}

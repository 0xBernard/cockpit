use crate::config::{Config, ProviderConfig};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{
    header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION},
    Client, StatusCode, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    env, fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Mutex as AsyncMutex, task::AbortHandle, time::Instant};

pub const XAI_OAUTH_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub const XAI_OAUTH_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
pub const XAI_OAUTH_ISSUER: &str = "https://auth.x.ai";
pub const DEFAULT_XAI_OAUTH_BASE_URL: &str = "https://cli-chat-proxy.grok.com/v1";
pub const DEFAULT_GROK_CLIENT_VERSION: &str = "1.0.67";

const DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const SIGN_IN_EXPIRED: &str = "Sign-in code expired — start again";
const REAUTH_REQUIRED: &str =
    "Grok OAuth re-authentication required. Sign in again from Providers.";

#[derive(Serialize, Deserialize, Clone)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug)]
pub enum OAuthError {
    NotAuthenticated,
    ReauthRequired(String),
    Upstream(String),
    InvalidConfig(String),
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAuthenticated => f.write_str("Not signed in to Grok OAuth"),
            Self::ReauthRequired(message)
            | Self::Upstream(message)
            | Self::InvalidConfig(message) => f.write_str(&redact_tokens(message, &[])),
        }
    }
}

impl std::error::Error for OAuthError {}

pub fn http_client() -> Client {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("Grok OAuth HTTP client configuration")
}

/// Override the issuer for offline tests with a local stub server.
pub fn issuer_from_env() -> String {
    env::var("COCKPIT_XAI_OAUTH_ISSUER")
        .ok()
        .filter(|issuer| !issuer.trim().is_empty())
        .unwrap_or_else(|| XAI_OAUTH_ISSUER.into())
}

pub fn token_path_for(cfg: &ProviderConfig) -> PathBuf {
    let home = if cfg!(windows) {
        env::var_os("USERPROFILE").filter(|path| !path.is_empty())
    } else {
        None
    };
    let home = home
        .or_else(|| env::var_os("HOME").filter(|path| !path.is_empty()))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    // This environment override allows tests to isolate Cockpit's credentials.
    let token_file = env::var_os("COCKPIT_GROK_TOKEN_FILE").map(PathBuf::from);
    resolve_token_path(cfg.auth_source.as_deref(), token_file.as_deref(), &home)
}

fn resolve_token_path(
    auth_source: Option<&str>,
    token_file: Option<&Path>,
    home: &Path,
) -> PathBuf {
    if let Some(source) = auth_source.filter(|source| !source.trim().is_empty()) {
        PathBuf::from(source)
    } else if let Some(path) = token_file.filter(|path| !path.as_os_str().is_empty()) {
        path.to_path_buf()
    } else {
        Config::default_path(home).with_file_name("grok_oauth.json")
    }
}

pub fn save_token(path: &Path, token: &TokenPair) -> Result<(), OAuthError> {
    save_token_file(path, token)
        .map_err(|_| OAuthError::InvalidConfig("Could not save the Grok OAuth token file".into()))
}

fn save_token_file(path: &Path, token: &TokenPair) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(format!(".tmp-{}", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let mut file = options.open(&temporary)?;
        // Set the exact permissions even under a restrictive umask.
        let result = file
            .set_permissions(fs::Permissions::from_mode(0o600))
            .and_then(|()| write_token(&mut file, token));
        drop(file);
        finish_token_write(path, &temporary, result)
    }
    #[cfg(not(unix))]
    {
        let mut file = options.open(&temporary)?;
        let result = write_token(&mut file, token);
        drop(file);
        finish_token_write(path, &temporary, result)
    }
}

fn write_token(file: &mut fs::File, token: &TokenPair) -> io::Result<()> {
    serde_json::to_writer(&mut *file, token)?;
    file.flush()?;
    file.sync_all()
}

fn finish_token_write(path: &Path, temporary: &Path, result: io::Result<()>) -> io::Result<()> {
    let result = result.and_then(|()| fs::rename(temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub fn load_token(path: &Path) -> Result<Option<TokenPair>, OAuthError> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(OAuthError::InvalidConfig(
                "Could not read the Grok OAuth token file".into(),
            ));
        }
    };
    let token: TokenPair = serde_json::from_slice(&data)
        .map_err(|_| OAuthError::InvalidConfig("Invalid Grok OAuth token file".into()))?;
    if token.access_token.is_empty() || token.refresh_token.is_empty() {
        return Err(OAuthError::InvalidConfig(
            "Invalid Grok OAuth token file".into(),
        ));
    }
    Ok(Some(token))
}

fn delete_token(path: &Path) -> Result<(), OAuthError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(OAuthError::InvalidConfig(
            "Could not remove the Grok OAuth token file".into(),
        )),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis().min(i64::MAX as u128) as i64)
}

fn jwt_expiry_ms(access_token: &str) -> Option<i64> {
    let payload = URL_SAFE_NO_PAD
        .decode(access_token.split('.').nth(1)?)
        .ok()?;
    let claims: Value = serde_json::from_slice(&payload).ok()?;
    Some(claims.get("exp")?.as_i64()?.saturating_mul(1_000))
}

fn expiry_ms(token: &TokenPair) -> i64 {
    jwt_expiry_ms(&token.access_token).map_or(token.expires_at_ms, |jwt_exp| {
        token.expires_at_ms.min(jwt_exp)
    })
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

impl TokenResponse {
    fn into_pair(self, old_refresh_token: Option<&str>) -> Option<TokenPair> {
        let refresh_token = self
            .refresh_token
            .or_else(|| old_refresh_token.map(str::to_owned))?;
        if self.access_token.is_empty() || refresh_token.is_empty() {
            return None;
        }
        let expires_at_ms = match self.expires_in {
            Some(seconds) => now_ms().saturating_add(seconds.saturating_mul(1_000)),
            None => jwt_expiry_ms(&self.access_token).unwrap_or_else(|| now_ms() + 3_600_000),
        };
        Some(TokenPair {
            access_token: self.access_token,
            refresh_token,
            expires_at_ms,
        })
    }
}

#[derive(Default)]
struct TokenState {
    rejected_refresh: Option<String>,
}

type TokenLock = Arc<AsyncMutex<TokenState>>;
static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, TokenLock>>> = OnceLock::new();

fn token_lock(path: &Path) -> TokenLock {
    REGISTRY
        .get_or_init(Default::default)
        .lock()
        .expect("Grok OAuth token lock registry")
        .entry(path.to_path_buf())
        .or_default()
        .clone()
}

pub async fn ensure_fresh_token(
    client: &Client,
    issuer: &str,
    path: &Path,
    force: bool,
) -> Result<TokenPair, OAuthError> {
    refresh_if_needed(client, issuer, path, force, None).await
}

pub async fn force_refresh_token(
    client: &Client,
    issuer: &str,
    path: &Path,
    rejected_access_token: &str,
) -> Result<TokenPair, OAuthError> {
    refresh_if_needed(client, issuer, path, true, Some(rejected_access_token)).await
}

async fn refresh_if_needed(
    client: &Client,
    issuer: &str,
    path: &Path,
    force: bool,
    rejected_access_token: Option<&str>,
) -> Result<TokenPair, OAuthError> {
    let mut guard = token_lock(path).lock_owned().await;
    let token = load_token(path)?.ok_or(OAuthError::NotAuthenticated)?;
    if guard.rejected_refresh.as_deref() == Some(&token.refresh_token) {
        return Err(OAuthError::ReauthRequired(REAUTH_REQUIRED.into()));
    }
    let expires = expiry_ms(&token);
    if expires > now_ms() + 120_000 && !force {
        return Ok(token);
    }
    // Another request may have rotated this credential while we waited for the lock.
    if rejected_access_token.is_some_and(|rejected| rejected != token.access_token)
        && expires > now_ms()
    {
        return Ok(token);
    }

    let client = client.clone();
    let issuer = issuer.to_owned();
    let path = path.to_path_buf();
    // Refresh tokens rotate at the issuer. Finish persisting a rotation even if its caller
    // cancels the turn while the request is in flight.
    tokio::spawn(async move {
        match request_refresh(&client, &issuer, &token).await {
            Ok(refreshed) => {
                save_token(&path, &refreshed)?;
                guard.rejected_refresh = None;
                if expiry_ms(&refreshed) <= now_ms() {
                    return Err(OAuthError::Upstream(
                        "Grok OAuth returned an expired token".into(),
                    ));
                }
                Ok(refreshed)
            }
            Err(error @ OAuthError::ReauthRequired(_)) => {
                guard.rejected_refresh = Some(token.refresh_token);
                Err(error)
            }
            Err(OAuthError::Upstream(_)) if !force && expires > now_ms() => Ok(token),
            Err(error) => Err(error),
        }
    })
    .await
    .map_err(|_| OAuthError::Upstream("Grok OAuth refresh task stopped".into()))?
}

async fn request_refresh(
    client: &Client,
    issuer: &str,
    token: &TokenPair,
) -> Result<TokenPair, OAuthError> {
    let response = client
        .post(issuer_endpoint(issuer, "token")?)
        .header(ACCEPT, "application/json")
        .timeout(Duration::from_secs(15))
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", token.refresh_token.as_str()),
            ("client_id", XAI_OAUTH_CLIENT_ID),
        ])
        .send()
        .await
        .map_err(|_| {
            OAuthError::Upstream("Could not refresh Grok OAuth token (network error)".into())
        })?;
    let status = response.status();
    if matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED) {
        return Err(OAuthError::ReauthRequired(REAUTH_REQUIRED.into()));
    }
    if !status.is_success() {
        if response
            .json::<Value>()
            .await
            .is_ok_and(|body| body["error"].as_str() == Some("invalid_grant"))
        {
            return Err(OAuthError::ReauthRequired(REAUTH_REQUIRED.into()));
        }
        return Err(OAuthError::Upstream(format!(
            "Could not refresh Grok OAuth token (HTTP {})",
            status.as_u16()
        )));
    }
    response
        .json::<TokenResponse>()
        .await
        .ok()
        .and_then(|response| response.into_pair(Some(&token.refresh_token)))
        .ok_or_else(|| OAuthError::Upstream("Invalid Grok OAuth refresh response".into()))
}

fn allowed_host(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn is_local_http(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
}

fn is_safe_url(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
}

fn issuer_endpoint(issuer: &str, endpoint: &str) -> Result<Url, OAuthError> {
    let invalid = || OAuthError::InvalidConfig("Invalid Grok OAuth issuer URL".into());
    let mut url = Url::parse(issuer).map_err(|_| invalid())?;
    let is_xai = url
        .host_str()
        .is_some_and(|host| url.scheme() == "https" && allowed_host(host, "x.ai"));
    // The daemon's offline endpoint test runs against a loopback issuer.
    if !(is_safe_url(&url) && url.query().is_none() && (is_xai || is_local_http(&url))) {
        return Err(invalid());
    }
    url.path_segments_mut()
        .map_err(|_| invalid())?
        .pop_if_empty()
        .push("oauth2")
        .extend(endpoint.split('/'));
    Ok(url)
}

pub fn validate_oauth_base_url(base_url: &str) -> Result<Url, OAuthError> {
    validate_base_url(base_url, false)
}

pub(crate) fn validate_base_url(
    base_url: &str,
    allow_insecure_localhost: bool,
) -> Result<Url, OAuthError> {
    let invalid = || {
        OAuthError::InvalidConfig("Grok OAuth base URL must use HTTPS on x.ai or grok.com".into())
    };
    let url = Url::parse(base_url).map_err(|_| invalid())?;
    let is_grok = url.host_str().is_some_and(|host| {
        url.scheme() == "https" && (allowed_host(host, "x.ai") || allowed_host(host, "grok.com"))
    });
    if is_safe_url(&url)
        && url.query().is_none()
        && (is_grok || (allow_insecure_localhost && is_local_http(&url)))
    {
        Ok(url)
    } else {
        Err(invalid())
    }
}

pub fn oauth_headers(base_url: &str, access_token: &str) -> Result<HeaderMap, OAuthError> {
    let url = validate_oauth_base_url(base_url)?;
    build_headers(&url, access_token, false)
}

#[cfg(test)]
pub(crate) fn oauth_headers_for_test(
    base_url: &str,
    access_token: &str,
) -> Result<HeaderMap, OAuthError> {
    let url = validate_base_url(base_url, true)?;
    build_headers(&url, access_token, is_local_http(&url))
}

fn build_headers(url: &Url, access_token: &str, test_proxy: bool) -> Result<HeaderMap, OAuthError> {
    let mut headers = HeaderMap::new();
    let mut bearer = HeaderValue::from_str(&format!("Bearer {access_token}"))
        .map_err(|_| OAuthError::InvalidConfig("Invalid Grok OAuth access token".into()))?;
    bearer.set_sensitive(true);
    headers.insert(AUTHORIZATION, bearer);
    if url.host_str() == Some("cli-chat-proxy.grok.com") || test_proxy {
        headers.insert("x-xai-token-auth", HeaderValue::from_static("xai-grok-cli"));
        headers.insert(
            "x-authenticateresponse",
            HeaderValue::from_static("authenticate-response"),
        );
        headers.insert("x-grok-client-mode", HeaderValue::from_static("headless"));
        let version = env::var("COCKPIT_GROK_CLIENT_VERSION")
            .unwrap_or_else(|_| DEFAULT_GROK_CLIENT_VERSION.into());
        let version = HeaderValue::from_str(&version)
            .map_err(|_| OAuthError::InvalidConfig("Invalid Grok client version header".into()))?;
        headers.insert("x-grok-client-version", version);
        headers.insert(
            "x-grok-client-identifier",
            HeaderValue::from_static("grok-shell"),
        );
    }
    Ok(headers)
}

pub fn redact_tokens(text: &str, known_secrets: &[&str]) -> String {
    static TOKEN_PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    let mut redacted = text.to_owned();
    for secret in known_secrets.iter().filter(|secret| !secret.is_empty()) {
        redacted = redacted.replace(secret, "[redacted]");
    }
    TOKEN_PATTERN
        .get_or_init(|| {
            regex::Regex::new(
                r#"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]+|\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+|\b(?:access_token|refresh_token|device_code)\s*["']?\s*[:=]\s*["']?[^\s"',;}\]]+"#,
            )
            .expect("Grok OAuth redaction pattern")
        })
        .replace_all(&redacted, "[redacted]")
        .into_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceFlowState {
    Idle,
    Pending,
    Succeeded,
    Failed,
}

#[derive(Clone, Serialize)]
pub struct DeviceFlowStatus {
    pub state: DeviceFlowState,
    pub verification_uri: Option<String>,
    pub verification_uri_complete: Option<String>,
    pub user_code: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub error: Option<String>,
}

impl DeviceFlowStatus {
    fn with_state(state: DeviceFlowState) -> Self {
        Self {
            state,
            verification_uri: None,
            verification_uri_complete: None,
            user_code: None,
            expires_at_ms: None,
            error: None,
        }
    }
}

#[derive(Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_in: u64,
    interval: u64,
}

struct DeviceFlow {
    token_path: PathBuf,
    token_url: Url,
    generation: u64,
    deadline: Instant,
    device_code: String,
    interval: Duration,
}

struct DeviceFlowRecord {
    generation: u64,
    status: DeviceFlowStatus,
    poll: Option<AbortHandle>,
}

type DeviceFlows = HashMap<String, DeviceFlowRecord>;
static DEVICE_FLOWS: OnceLock<AsyncMutex<DeviceFlows>> = OnceLock::new();

fn flows() -> &'static AsyncMutex<DeviceFlows> {
    DEVICE_FLOWS.get_or_init(Default::default)
}

fn flow_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn reset_flow(records: &mut DeviceFlows, key: String) -> u64 {
    let generation = records.get(&key).map_or(1, |record| record.generation + 1);
    if let Some(previous) = records.insert(
        key,
        DeviceFlowRecord {
            generation,
            status: DeviceFlowStatus::with_state(DeviceFlowState::Idle),
            poll: None,
        },
    ) {
        if let Some(poll) = previous.poll {
            poll.abort();
        }
    }
    generation
}

pub async fn start_device_login(
    client: &Client,
    issuer: &str,
    token_path: &Path,
) -> Result<DeviceFlowStatus, String> {
    let device_url = issuer_endpoint(issuer, "device/code").map_err(|error| error.to_string())?;
    let token_url = issuer_endpoint(issuer, "token").map_err(|error| error.to_string())?;
    let key = flow_key(token_path);
    let generation = reset_flow(&mut *flows().lock().await, key.clone());
    let response = client
        .post(device_url)
        .header(ACCEPT, "application/json")
        .timeout(Duration::from_secs(20))
        .form(&[
            ("client_id", XAI_OAUTH_CLIENT_ID),
            ("scope", XAI_OAUTH_SCOPE),
        ])
        .send()
        .await
        .map_err(|_| "Could not reach the Grok OAuth device sign-in endpoint".to_owned())?;
    if response.status() != StatusCode::OK {
        return Err(format!(
            "Grok OAuth device sign-in returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let code: DeviceCodeResponse = response
        .json()
        .await
        .map_err(|_| "Invalid Grok OAuth device sign-in response".to_owned())?;
    let invalid_response = || "Invalid Grok OAuth device sign-in response".to_owned();
    if code.device_code.is_empty() || code.user_code.is_empty() || code.expires_in == 0 {
        return Err(invalid_response());
    }
    let verification_complete = code
        .verification_uri_complete
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| code.verification_uri.clone());
    for field in [
        &code.user_code,
        &code.verification_uri,
        &verification_complete,
    ] {
        if field.contains(&code.device_code) {
            return Err(invalid_response());
        }
    }
    if !valid_verification_uri(&code.verification_uri)
        || !valid_verification_uri(&verification_complete)
    {
        return Err(invalid_response());
    }

    let deadline = Instant::now()
        .checked_add(Duration::from_secs(code.expires_in))
        .ok_or_else(invalid_response)?;
    let expires_in_ms = i64::try_from(code.expires_in)
        .unwrap_or(i64::MAX)
        .saturating_mul(1_000);
    let status = DeviceFlowStatus {
        state: DeviceFlowState::Pending,
        verification_uri: Some(code.verification_uri),
        verification_uri_complete: Some(verification_complete),
        user_code: Some(code.user_code),
        expires_at_ms: Some(now_ms().saturating_add(expires_in_ms)),
        error: None,
    };
    let flow = DeviceFlow {
        token_path: token_path.to_path_buf(),
        token_url,
        generation,
        deadline,
        device_code: code.device_code,
        interval: Duration::from_secs(code.interval.max(1)),
    };
    let mut records = flows().lock().await;
    let record = records
        .get_mut(&key)
        .filter(|record| record.generation == generation)
        .ok_or_else(|| "Grok OAuth device sign-in was superseded".to_owned())?;
    record.status = status.clone();
    record.poll = Some(tokio::spawn(poll_device_login(client.clone(), flow)).abort_handle());
    Ok(status)
}

fn valid_verification_uri(uri: &str) -> bool {
    Url::parse(uri).is_ok_and(|url| {
        url.scheme() == "https"
            && is_safe_url(&url)
            && url
                .host_str()
                .is_some_and(|host| allowed_host(host, "x.ai"))
    })
}

pub async fn device_flow_status(token_path: &Path) -> DeviceFlowStatus {
    let lock = token_lock(token_path);
    let guard = lock.lock().await;
    let records = flows().lock().await;
    let token = || load_token(token_path).ok().flatten();
    let has_credential = || {
        token().is_some_and(|token| guard.rejected_refresh.as_deref() != Some(&token.refresh_token))
    };
    if let Some(record) = records.get(&flow_key(token_path)) {
        match record.status.state {
            DeviceFlowState::Idle => {}
            DeviceFlowState::Succeeded if !has_credential() => {
                return DeviceFlowStatus::with_state(DeviceFlowState::Idle);
            }
            _ => return record.status.clone(),
        }
    }
    if has_credential() {
        DeviceFlowStatus::with_state(DeviceFlowState::Succeeded)
    } else {
        DeviceFlowStatus::with_state(DeviceFlowState::Idle)
    }
}

pub async fn clear_device_flow(token_path: &Path) {
    reset_flow(&mut *flows().lock().await, flow_key(token_path));
}

pub async fn logout(client: &Client, issuer: &str, token_path: &Path) -> Result<(), OAuthError> {
    let token = {
        let lock = token_lock(token_path);
        let mut guard = lock.lock().await;
        // Hold the flow lock through deletion so completion cannot reinstall the token.
        let mut records = flows().lock().await;
        reset_flow(&mut records, flow_key(token_path));
        let token = load_token(token_path).ok().flatten();
        delete_token(token_path)?;
        guard.rejected_refresh = None;
        token
    };
    if let (Some(token), Ok(url)) = (token, issuer_endpoint(issuer, "revoke")) {
        let _ = client
            .post(url)
            .timeout(Duration::from_secs(5))
            .form(&[
                ("client_id", XAI_OAUTH_CLIENT_ID),
                ("token", token.refresh_token.as_str()),
            ])
            .send()
            .await;
    }
    Ok(())
}

async fn poll_device_login(client: Client, flow: DeviceFlow) {
    let result = poll_device_token(&client, &flow).await;
    let lock = token_lock(&flow.token_path);
    let mut guard = lock.lock().await;
    let mut records = flows().lock().await;
    let Some(record) = records
        .get_mut(&flow_key(&flow.token_path))
        .filter(|record| record.generation == flow.generation)
    else {
        return;
    };
    // Hold both locks through rename so a newer sign-in, refresh or logout cannot interleave.
    match result
        .and_then(|token| save_token(&flow.token_path, &token).map_err(|error| error.to_string()))
    {
        Ok(()) => {
            guard.rejected_refresh = None;
            record.status = DeviceFlowStatus::with_state(DeviceFlowState::Succeeded);
        }
        Err(error) => {
            record.status = DeviceFlowStatus::with_state(DeviceFlowState::Failed);
            record.status.error = Some(error);
        }
    }
    record.poll = None;
}

async fn current_generation(flow: &DeviceFlow) -> bool {
    flows()
        .lock()
        .await
        .get(&flow_key(&flow.token_path))
        .is_some_and(|record| record.generation == flow.generation)
}

async fn poll_device_token(client: &Client, flow: &DeviceFlow) -> Result<TokenPair, String> {
    let mut interval = flow.interval;
    loop {
        if !current_generation(flow).await {
            return Err("Grok OAuth device sign-in was superseded".into());
        }
        let wait = interval.min(flow.deadline.saturating_duration_since(Instant::now()));
        tokio::time::sleep(wait).await;
        if !current_generation(flow).await {
            return Err("Grok OAuth device sign-in was superseded".into());
        }
        if Instant::now() >= flow.deadline {
            return Err(SIGN_IN_EXPIRED.into());
        }
        let poll = async {
            let response = client
                .post(flow.token_url.clone())
                .header(ACCEPT, "application/json")
                .timeout(Duration::from_secs(15))
                .form(&[
                    ("grant_type", DEVICE_GRANT_TYPE),
                    ("client_id", XAI_OAUTH_CLIENT_ID),
                    ("device_code", flow.device_code.as_str()),
                ])
                .send()
                .await
                .map_err(|_| "Could not reach the Grok OAuth token endpoint".to_owned())?;
            let status = response.status();
            let body = response.json::<Value>().await.ok();
            Ok::<_, String>((status, body))
        };
        let (status, body) = tokio::time::timeout_at(flow.deadline, poll)
            .await
            .map_err(|_| SIGN_IN_EXPIRED.to_owned())??;
        let body = body.unwrap_or(Value::Null);
        if status == StatusCode::OK {
            return serde_json::from_value::<TokenResponse>(body)
                .ok()
                .and_then(|response| response.into_pair(None))
                .ok_or_else(|| "Invalid Grok OAuth device token response".into());
        }
        match body.get("error").and_then(Value::as_str) {
            Some("authorization_pending") => {}
            Some("slow_down") => interval = interval.saturating_add(Duration::from_secs(5)),
            Some("access_denied" | "authorization_denied") => {
                return Err("Sign-in was denied".into())
            }
            Some("expired_token") => return Err(SIGN_IN_EXPIRED.into()),
            error => {
                let detail = body
                    .get("error_description")
                    .and_then(Value::as_str)
                    .or(error)
                    .unwrap_or("Grok OAuth token request failed");
                let mut secrets = vec![flow.device_code.as_str()];
                secrets.extend(
                    ["access_token", "refresh_token", "id_token"]
                        .iter()
                        .filter_map(|key| body.get(key).and_then(Value::as_str)),
                );
                return Err(redact_tokens(detail, &secrets).chars().take(300).collect());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        future::Future,
        sync::atomic::{AtomicUsize, Ordering},
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
        sync::Notify,
        task::JoinHandle,
        time::timeout,
    };

    const TEST_TIMEOUT: Duration = Duration::from_secs(8);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            Self(env::temp_dir().join(format!("cockpit-grok-oauth-{}", uuid::Uuid::now_v7())))
        }

        fn token_path(&self) -> PathBuf {
            self.0.join("grok_oauth.json")
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    async fn stub_listener() -> (String, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        (
            format!("http://{}", listener.local_addr().unwrap()),
            listener,
        )
    }

    async fn read_request(socket: TcpStream) -> (String, String, TcpStream) {
        let mut reader = BufReader::new(socket);
        let mut request = String::new();
        reader.read_line(&mut request).await.unwrap();
        let mut content_length = 0;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).await.unwrap();
        (
            request,
            String::from_utf8(body).unwrap(),
            reader.into_inner(),
        )
    }

    async fn respond(mut socket: TcpStream, status: &str, body: Value) -> io::Result<()> {
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await
    }

    async fn stub<F>(
        handler: impl Fn(String, String, TcpStream) -> F + Send + Sync + 'static,
    ) -> (String, JoinHandle<()>)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (issuer, listener) = stub_listener().await;
        let task = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let (request, form, socket) = timeout(TEST_TIMEOUT, read_request(socket))
                    .await
                    .expect("OAuth stub request timed out");
                tokio::spawn(handler(request, form, socket));
            }
        });
        (issuer, task)
    }

    fn pair(access_token: &str, refresh_token: &str, expires_at_ms: i64) -> TokenPair {
        TokenPair {
            access_token: access_token.into(),
            refresh_token: refresh_token.into(),
            expires_at_ms,
        }
    }

    fn device_code(device_code: &str, user_code: &str) -> Value {
        json!({
            "device_code": device_code,
            "user_code": user_code,
            "verification_uri": "https://accounts.x.ai/oauth2/device",
            "verification_uri_complete": format!("https://accounts.x.ai/oauth2/device?user_code={user_code}"),
            "expires_in": 60,
            "interval": 1
        })
    }

    async fn wait_for_flow(path: &Path, wanted: DeviceFlowState) -> DeviceFlowStatus {
        timeout(TEST_TIMEOUT, async {
            loop {
                let status = device_flow_status(path).await;
                if status.state == wanted {
                    return status;
                }
                assert!(status.state != DeviceFlowState::Failed, "OAuth flow failed");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("OAuth flow timed out in test")
    }

    #[test]
    fn token_path_precedence() {
        let home = Path::new("/test/home");
        let env = Path::new("/test/env/oauth.json");
        assert_eq!(
            resolve_token_path(Some("/test/custom/oauth.json"), Some(env), home),
            Path::new("/test/custom/oauth.json")
        );
        assert_eq!(resolve_token_path(Some(""), Some(env), home), env);
        assert_eq!(
            resolve_token_path(None, Some(Path::new("")), home),
            home.join(".config/cockpit/grok_oauth.json")
        );
    }

    #[test]
    fn token_expiry_uses_earlier_file_or_jwt_expiry() {
        let expires_at_ms = now_ms() + 60_000;
        let exp = now_ms() / 1_000 + 30;
        let jwt = format!(
            "header.{}.signature",
            URL_SAFE_NO_PAD.encode(json!({"exp": exp}).to_string())
        );
        assert_eq!(
            expiry_ms(&pair(&jwt, "refresh", expires_at_ms)),
            exp * 1_000
        );
        assert_eq!(
            expiry_ms(&pair(&jwt, "refresh", expires_at_ms - 70_000)),
            expires_at_ms - 70_000
        );
        assert_eq!(
            expiry_ms(&pair("malformed.!.jwt", "refresh", expires_at_ms)),
            expires_at_ms
        );
        let response: TokenResponse =
            serde_json::from_value(json!({"access_token": jwt, "refresh_token": "refresh"}))
                .unwrap();
        assert_eq!(response.into_pair(None).unwrap().expires_at_ms, exp * 1_000);
        let response: TokenResponse = serde_json::from_value(
            json!({"access_token": "malformed.!.jwt", "refresh_token": "refresh"}),
        )
        .unwrap();
        assert!(response.into_pair(None).unwrap().expires_at_ms >= expires_at_ms);
    }

    #[tokio::test]
    async fn refresh_single_flight_rotates_and_persists_token() {
        let requests = Arc::new(AtomicUsize::new(0));
        let (issuer, server) = stub({
            let requests = requests.clone();
            move |request, form, socket| {
                let requests = requests.clone();
                async move {
                    assert!(request.starts_with("POST /oauth2/token "));
                    assert!(form.contains("grant_type=refresh_token"));
                    assert!(form.contains("refresh_token=fake-old-refresh"));
                    requests.fetch_add(1, Ordering::SeqCst);
                    respond(
                        socket,
                        "200 OK",
                        json!({"access_token": "fake-new-access", "refresh_token": "fake-new-refresh", "expires_in": 3600}),
                    )
                    .await
                    .unwrap();
                }
            }
        })
        .await;
        let dir = TestDirectory::new();
        let path = dir.token_path();
        let client = http_client();
        save_token(
            &path,
            &pair("fake-old-access", "fake-old-refresh", now_ms() + 10_000),
        )
        .unwrap();
        let results = futures_util::future::join_all(
            (0..10).map(|_| ensure_fresh_token(&client, &issuer, &path, false)),
        )
        .await;
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        for result in results {
            let token = result.unwrap();
            assert_eq!(token.access_token, "fake-new-access");
            assert_eq!(token.refresh_token, "fake-new-refresh");
        }
        let persisted = load_token(&path).unwrap().unwrap();
        assert_eq!(persisted.refresh_token, "fake-new-refresh");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn refresh_keeps_old_refresh_token_if_omitted() {
        let (issuer, server) = stub(|_, _, socket| async {
            respond(
                socket,
                "200 OK",
                json!({"access_token": "fake-new-access", "expires_in": 3600}),
            )
            .await
            .unwrap();
        })
        .await;
        let dir = TestDirectory::new();
        let path = dir.token_path();
        save_token(
            &path,
            &pair("fake-old-access", "fake-old-refresh", now_ms()),
        )
        .unwrap();
        let refreshed = ensure_fresh_token(&http_client(), &issuer, &path, false)
            .await
            .unwrap();
        assert_eq!(refreshed.refresh_token, "fake-old-refresh");
        assert_eq!(
            load_token(&path).unwrap().unwrap().refresh_token,
            "fake-old-refresh"
        );
        server.abort();
    }

    #[tokio::test]
    async fn cancelled_refresh_caller_still_persists_rotation() {
        let requested = Arc::new(Notify::new());
        let finish = Arc::new(Notify::new());
        let requests = Arc::new(AtomicUsize::new(0));
        let (issuer, server) = stub({
            let requested = requested.clone();
            let finish = finish.clone();
            let requests = requests.clone();
            move |_, _, socket| {
                let requested = requested.clone();
                let finish = finish.clone();
                let requests = requests.clone();
                async move {
                    requests.fetch_add(1, Ordering::SeqCst);
                    requested.notify_one();
                    finish.notified().await;
                    respond(
                        socket,
                        "200 OK",
                        json!({"access_token": "fake-new-access", "refresh_token": "fake-new-refresh"}),
                    )
                    .await
                    .unwrap();
                }
            }
        })
        .await;
        let dir = TestDirectory::new();
        let path = dir.token_path();
        let client = http_client();
        save_token(
            &path,
            &pair("fake-old-access", "fake-old-refresh", now_ms()),
        )
        .unwrap();
        let caller = {
            let client = client.clone();
            let issuer = issuer.clone();
            let path = path.clone();
            tokio::spawn(async move { ensure_fresh_token(&client, &issuer, &path, false).await })
        };
        timeout(TEST_TIMEOUT, requested.notified()).await.unwrap();
        caller.abort();
        assert!(caller.await.is_err());
        finish.notify_one();
        let refreshed = timeout(
            TEST_TIMEOUT,
            ensure_fresh_token(&client, &issuer, &path, false),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(refreshed.refresh_token, "fake-new-refresh");
        assert_eq!(
            load_token(&path).unwrap().unwrap().refresh_token,
            "fake-new-refresh"
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn invalid_grant_marks_disk_credential_dead_without_retry() {
        let requests = Arc::new(AtomicUsize::new(0));
        let (issuer, server) = stub({
            let requests = requests.clone();
            move |_, _, socket| {
                let requests = requests.clone();
                async move {
                    requests.fetch_add(1, Ordering::SeqCst);
                    respond(socket, "400 Bad Request", json!({"error": "invalid_grant"}))
                        .await
                        .unwrap();
                }
            }
        })
        .await;
        let dir = TestDirectory::new();
        let path = dir.token_path();
        let client = http_client();
        save_token(&path, &pair("fake-access", "fake-refresh", now_ms())).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                ensure_fresh_token(&client, &issuer, &path, false).await,
                Err(OAuthError::ReauthRequired(_))
            ));
        }
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert!(path.exists());
        assert_eq!(device_flow_status(&path).await.state, DeviceFlowState::Idle);
        server.abort();
    }

    #[tokio::test]
    async fn device_flow_waits_for_approval_then_saves_tokens() {
        let polls = Arc::new(AtomicUsize::new(0));
        let (issuer, server) = stub({
            let polls = polls.clone();
            move |request, form, socket| {
                let polls = polls.clone();
                async move {
                    if request.starts_with("POST /oauth2/device/code ") {
                        assert!(form.contains(&format!("client_id={XAI_OAUTH_CLIENT_ID}")));
                        assert!(form.contains("scope=openid+profile+email+offline_access+grok-cli%3Aaccess+api%3Aaccess"));
                        respond(socket, "200 OK", device_code("SECRET_DEVICE_CODE", "TEST-CODE"))
                            .await
                            .unwrap();
                    } else {
                        assert!(request.starts_with("POST /oauth2/token "));
                        assert!(form.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"));
                        assert!(form.contains("device_code=SECRET_DEVICE_CODE"));
                        if polls.fetch_add(1, Ordering::SeqCst) < 2 {
                            respond(
                                socket,
                                "400 Bad Request",
                                json!({"error": "authorization_pending"}),
                            )
                            .await
                            .unwrap();
                        } else {
                            respond(
                                socket,
                                "200 OK",
                                json!({"access_token": "stub-device-access", "refresh_token": "stub-device-refresh"}),
                            )
                            .await
                            .unwrap();
                        }
                    }
                }
            }
        })
        .await;
        let dir = TestDirectory::new();
        let path = dir.token_path();
        let status = start_device_login(&http_client(), &issuer, &path)
            .await
            .unwrap();
        assert_eq!(status.state, DeviceFlowState::Pending);
        assert_eq!(status.user_code.as_deref(), Some("TEST-CODE"));
        let current = device_flow_status(&path).await;
        assert_eq!(current.state, DeviceFlowState::Pending);
        assert_eq!(
            current.verification_uri_complete,
            status.verification_uri_complete
        );
        let serialized = serde_json::to_string(&current).unwrap();
        for secret in ["SECRET_DEVICE_CODE", "access_token", "refresh_token"] {
            assert!(!serialized.contains(secret));
        }
        assert!(!path.exists());
        wait_for_flow(&path, DeviceFlowState::Succeeded).await;
        assert_eq!(polls.load(Ordering::SeqCst), 3);
        let token = load_token(&path).unwrap().unwrap();
        assert_eq!(token.access_token, "stub-device-access");
        assert_eq!(token.refresh_token, "stub-device-refresh");
        clear_device_flow(&path).await;
        assert_eq!(
            device_flow_status(&path).await.state,
            DeviceFlowState::Succeeded
        );
        server.abort();
    }

    #[tokio::test]
    async fn superseded_flow_cannot_save_late_approval() {
        let first_poll = Arc::new(Notify::new());
        let first_review = Arc::new(Notify::new());
        let first_attempted_response = Arc::new(Notify::new());
        let starts = Arc::new(AtomicUsize::new(0));
        let (issuer, server) = stub({
            let first_poll = first_poll.clone();
            let first_review = first_review.clone();
            let first_attempted_response = first_attempted_response.clone();
            move |request, form, socket| {
                let first_poll = first_poll.clone();
                let first_review = first_review.clone();
                let first_attempted_response = first_attempted_response.clone();
                let starts = starts.clone();
                async move {
                    if request.starts_with("POST /oauth2/device/code ") {
                        let body = if starts.fetch_add(1, Ordering::SeqCst) == 0 {
                            device_code("fake-device-first", "TEST-ONE")
                        } else {
                            device_code("fake-device-second", "TEST-TWO")
                        };
                        respond(socket, "200 OK", body).await.unwrap();
                    } else if form.contains("device_code=fake-device-first") {
                        first_poll.notify_one();
                        first_review.notified().await;
                        let _ = respond(
                            socket,
                            "200 OK",
                            json!({"access_token": "fake-first-access", "refresh_token": "fake-first-refresh"}),
                        )
                        .await;
                        first_attempted_response.notify_one();
                    } else {
                        assert!(form.contains("device_code=fake-device-second"));
                        respond(
                            socket,
                            "200 OK",
                            json!({"access_token": "fake-second-access", "refresh_token": "fake-second-refresh"}),
                        )
                        .await
                        .unwrap();
                    }
                }
            }
        })
        .await;
        let dir = TestDirectory::new();
        let path = dir.token_path();
        let client = http_client();
        start_device_login(&client, &issuer, &path).await.unwrap();
        timeout(TEST_TIMEOUT, first_poll.notified()).await.unwrap();
        let second = start_device_login(&client, &issuer, &path).await.unwrap();
        assert_eq!(second.user_code.as_deref(), Some("TEST-TWO"));
        first_review.notify_one();
        timeout(TEST_TIMEOUT, first_attempted_response.notified())
            .await
            .unwrap();
        let pending = device_flow_status(&path).await;
        assert_eq!(pending.state, DeviceFlowState::Pending);
        assert_eq!(pending.user_code.as_deref(), Some("TEST-TWO"));
        assert!(!path.exists());
        wait_for_flow(&path, DeviceFlowState::Succeeded).await;
        assert_eq!(
            load_token(&path).unwrap().unwrap().access_token,
            "fake-second-access"
        );
        server.abort();
    }

    #[test]
    fn sends_grok_proxy_headers_only_to_proxy() {
        let headers = oauth_headers(DEFAULT_XAI_OAUTH_BASE_URL, "fake-bearer").unwrap();
        assert_eq!(headers.len(), 6);
        assert_eq!(headers[AUTHORIZATION], "Bearer fake-bearer");
        assert!(headers[AUTHORIZATION].is_sensitive());
        assert_eq!(headers["x-xai-token-auth"], "xai-grok-cli");
        assert_eq!(headers["x-authenticateresponse"], "authenticate-response");
        assert_eq!(headers["x-grok-client-mode"], "headless");
        assert_eq!(
            headers["x-grok-client-version"],
            env::var("COCKPIT_GROK_CLIENT_VERSION")
                .unwrap_or_else(|_| DEFAULT_GROK_CLIENT_VERSION.into())
                .as_str()
        );
        assert_eq!(headers["x-grok-client-identifier"], "grok-shell");
        let api_headers = oauth_headers("https://api.x.ai/v1", "fake-bearer").unwrap();
        assert_eq!(api_headers.len(), 1);
        assert_eq!(api_headers[AUTHORIZATION], "Bearer fake-bearer");
        assert!(validate_oauth_base_url("http://api.x.ai/v1").is_err());
        assert!(validate_oauth_base_url("http://127.0.0.1/v1").is_err());
        assert!(validate_oauth_base_url("https://evil.example.com/v1").is_err());
        assert!(validate_oauth_base_url("https://evilx.ai/v1").is_err());
        assert!(validate_oauth_base_url("https://api.x.ai@evil.example/v1").is_err());
    }

    #[tokio::test]
    #[ignore]
    async fn live_xai_device_code_start() {
        let directory =
            env::temp_dir().join(format!("cockpit-live-probe-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&directory).unwrap();
        let token_path = directory.join("grok_oauth.json");
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let status = start_device_login(&client, XAI_OAUTH_ISSUER, &token_path).await;
        clear_device_flow(&token_path).await;
        let saved_token = token_path.exists();
        fs::remove_dir_all(&directory).unwrap();
        assert!(!saved_token);
        let status = status.expect("Live xAI OAuth device-code initiation failed");
        assert_eq!(status.state, DeviceFlowState::Pending);
        assert!(status
            .verification_uri
            .is_some_and(|uri| uri.contains("x.ai")));
        assert!(status.user_code.is_some_and(|code| !code.is_empty()));
        assert!(status
            .verification_uri_complete
            .is_some_and(|uri| !uri.is_empty()));
        println!("Live auth.x.ai device-code initiation returned HTTP 200.");
    }
}

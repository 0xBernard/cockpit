//! Local public client. Only the desktop may open a browser. No tokens cross IPC.
use crate::{store::now_unix_secs, BackendResult as Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    ptr::{null, null_mut},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use url::Url;
use windows_sys::Win32::{
    Foundation::LocalFree, Security::Cryptography::*, Storage::FileSystem::*,
    UI::Shell::ShellExecuteW,
};

const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const DYNAMIC: &str = "dynamic_agent_client";
const PERMISSION: &str = "chatgpt.tokens.use.direct";
const LOGIN: &str = "Connect your ChatGPT plan from Providers.";
const DENIED: &str = "ChatGPT plan access was not authorized. Continue with ChatGPT to enable it.";
const INVALID: &str = "Invalid OpenAI identity or token response.";
const DISCOVERY: &str = "https://auth.openai.com/.well-known/openid-configuration";

#[derive(Serialize, Deserialize, Default)]
struct Vault {
    host: String,
    client: String,
    subject: String,
    session: Option<Session>,
}
#[derive(Serialize, Deserialize)]
struct Session {
    access: String,
    refresh: String,
    id: String,
    expires: u64,
    scope: String,
}

impl Session {
    fn plan_enabled(&self) -> bool {
        self.scope.split_whitespace().any(|s| s == PERMISSION)
    }
}
#[derive(Deserialize)]
struct Grant {
    access_token: String,
    refresh_token: String,
    expires_in: u64,
    token_type: String,
    scope: Option<String>,
    id_token: Option<String>,
}
#[derive(Deserialize)]
struct Identity {
    sub: String,
    nonce: Option<String>,
}

fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| "Cannot generate login challenge")?;
    Ok(B64.encode(bytes))
}

fn protect(mut value: Vec<u8>, encrypt: bool) -> Result<Vec<u8>> {
    let data = CRYPT_INTEGER_BLOB {
        cbData: value.len().try_into()?,
        pbData: value.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // DPAPI allocates the output for the current Windows user. Copy, then LocalFree.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &data,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &data,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err("Windows credential protection failed".into());
        }
        let copy = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(copy)
    }
}
fn dir() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LocalAppData unavailable")?)
            .join("Cockpit")
            .join("identity"),
    )
}
fn read() -> Result<Vault> {
    match fs::read(dir()?.join("chatgpt.dpapi")) {
        Ok(bytes) => Ok(serde_json::from_slice(&protect(bytes, false)?)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vault::default()),
        Err(e) => Err(e.into()),
    }
}
async fn lock() -> Result<fs::File> {
    fs::create_dir_all(dir()?)?;
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir()?.join("oauth.lock"))?;
    for _ in 0..120 {
        if file.try_lock().is_ok() {
            return Ok(file);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("ChatGPT account busy. Try again.".into())
}
fn save(v: &Vault) -> Result<()> {
    let tmp = dir()?.join("chatgpt.tmp");
    let dest = dir()?.join("chatgpt.dpapi");
    fs::write(&tmp, protect(serde_json::to_vec(v)?, true)?)?;
    let wide = |p: PathBuf| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    // Both buffers remain valid until MoveFileExW returns.
    if unsafe {
        MoveFileExW(
            wide(tmp).as_ptr(),
            wide(dest).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
pub(super) fn plan_enabled() -> Result<Option<bool>> {
    Ok(read()?.session.map(|s| s.plan_enabled()))
}
fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?)
}
async fn endpoint(key: &str) -> Result<String> {
    let doc: Value = http()?
        .get(DISCOVERY)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let url = Url::parse(doc[key].as_str().ok_or(INVALID)?)?;
    if doc["issuer"] != ISSUER || url.origin().ascii_serialization() != ISSUER {
        return Err(INVALID.into());
    }
    Ok(url.to_string())
}
async fn verify(token: &str, client: &str, nonce: Option<&str>) -> Result<String> {
    let keys: JwkSet = http()?
        .get(endpoint("jwks_uri").await?)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let header = decode_header(token).map_err(|_| INVALID)?;
    let key = keys
        .find(header.kid.as_deref().ok_or(INVALID)?)
        .ok_or(INVALID)?;
    let mut rules = Validation::new(Algorithm::RS256);
    rules.set_audience(&[client]);
    rules.set_issuer(&[ISSUER]);
    rules.set_required_spec_claims(&["iss", "sub", "aud", "exp"]);
    rules.leeway = 0;
    let identity = decode::<Identity>(token, &DecodingKey::from_jwk(key)?, &rules)
        .map_err(|_| INVALID)?
        .claims;
    if identity.sub.is_empty() || nonce.is_some() && nonce != identity.nonce.as_deref() {
        return Err(INVALID.into());
    }
    Ok(identity.sub)
}

async fn exchange(v: &mut Vault, form: &[(&str, &str)], nonce: Option<&str>) -> Result<()> {
    let response = http()?
        .post("https://auth.openai.com/api/accounts/oauth/token")
        .form(form)
        .send()
        .await?;
    if !response.status().is_success() {
        return Err("Authorization expired or declined. Sign in again.".into());
    }
    let g: Grant = response.json().await.map_err(|_| INVALID)?;
    // Only refresh grants can retain an earlier scope. A new sign-in must
    // explicitly grant plan use, even when replacing an existing session.
    let scope = match (g.scope, nonce) {
        (Some(scope), _) => scope,
        (None, None) => v.session.as_ref().ok_or(INVALID)?.scope.clone(),
        (None, Some(_)) => String::new(),
    };
    if !g.token_type.eq_ignore_ascii_case("bearer")
        || g.access_token.is_empty()
        || g.refresh_token.is_empty()
        || g.expires_in == 0
    {
        return Err(INVALID.into());
    }
    let id = if let Some(id) = g.id_token {
        let sub = verify(&id, &v.client, nonce).await?;
        if !v.subject.is_empty() && v.subject != sub {
            return Err("Account does not match the original registration.".into());
        }
        v.subject = sub;
        id
    } else if nonce.is_none() {
        v.session.as_ref().ok_or(INVALID)?.id.clone()
    } else {
        return Err(INVALID.into());
    };
    v.session = Some(Session {
        access: g.access_token,
        refresh: g.refresh_token,
        id,
        scope,
        expires: now_unix_secs().saturating_add(g.expires_in),
    });
    save(v)?;
    if !v.session.as_ref().is_some_and(Session::plan_enabled) {
        return Err(DENIED.into());
    }
    Ok(())
}

pub(super) async fn access() -> Result<String> {
    let _lock = lock().await?;
    let mut v = read()?;
    let s = v.session.as_ref().ok_or(LOGIN)?;
    if !s.plan_enabled() {
        return Err(DENIED.into());
    }
    if s.expires <= now_unix_secs() + 60 {
        let client = v.client.clone();
        let refresh = s.refresh.clone();
        exchange(
            &mut v,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &client),
                ("refresh_token", &refresh),
                ("resource", RESOURCE),
            ],
            None,
        )
        .await?;
    }
    Ok(v.session.ok_or(LOGIN)?.access)
}

fn callback(target: &str, state: &str, old: &str) -> Result<(String, String)> {
    if !target.starts_with("/auth/callback?") {
        return Err(INVALID.into());
    }
    let url = Url::parse(&format!("http://127.0.0.1{target}"))?;
    let mut params = std::collections::HashMap::new();
    for (k, v) in url.query_pairs() {
        if params.insert(k, v).is_some() {
            return Err(INVALID.into());
        }
    }
    if params.get("state").map(|x| x.as_ref()) != Some(state) {
        return Err(INVALID.into());
    }
    if params.contains_key("error") {
        return Err(DENIED.into());
    }
    let client = params.get("client_id").map(|x| x.as_ref()).unwrap_or(old);
    let code = params.get("code").ok_or(INVALID)?;
    if code.is_empty() || client.is_empty() || client == DYNAMIC || !old.is_empty() && old != client
    {
        return Err(INVALID.into());
    }
    Ok((client.to_string(), code.to_string()))
}

async fn receive(listener: TcpListener, state: &str, old: &str) -> Result<(String, String)> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut line = String::new();
        if !matches!(
            timeout(
                Duration::from_secs(3),
                BufReader::new((&mut socket).take(16384)).read_line(&mut line)
            )
            .await,
            Ok(Ok(_))
        ) {
            continue;
        }
        let Some(target) = line
            .strip_prefix("GET ")
            .and_then(|s| s.split_once(" "))
            .map(|x| x.0)
        else {
            continue;
        };
        if !target.starts_with("/auth/callback?") {
            continue;
        }
        let grant = callback(target, state, old);
        let _=socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nReturn to Cockpit to check the sign-in result. You can close this tab.").await;
        return grant;
    }
}

pub async fn login() -> Result<()> {
    let _lock = lock().await?;
    let mut v = read()?;
    if v.host.is_empty() {
        v.host = uuid::Uuid::new_v4().urn().to_string();
        save(&v)?;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let redirect = format!(
        "http://127.0.0.1:{}/auth/callback",
        listener.local_addr()?.port()
    );
    let state = random()?;
    let nonce = random()?;
    let verifier = random()?;
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse("https://auth.openai.com/api/accounts/authorize")?;
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("redirect_uri", redirect.as_str()),
        ("state", &state),
        ("nonce", &nonce),
        ("resource", RESOURCE),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
        (
            "scope",
            "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
        ),
        ("ext_agent_host_id", &v.host),
        (
            "client_id",
            if v.client.is_empty() {
                DYNAMIC
            } else {
                &v.client
            },
        ),
    ]);
    if v.client.is_empty() {
        url.query_pairs_mut()
            .append_pair("agent_name_hint", "Cockpit");
    } else if v.session.as_ref().is_some_and(|s| !s.plan_enabled()) {
        url.query_pairs_mut().append_pair("prompt", "consent");
    }
    open_browser(url.as_str())?;
    let (client, code) = timeout(
        Duration::from_secs(180),
        receive(listener, &state, &v.client),
    )
    .await
    .map_err(|_| "Sign-in timed out")??;
    v.client = client.clone();
    // Keep this registration even if exchange fails or plan consent is missing.
    save(&v)?;
    exchange(
        &mut v,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &client),
            ("code", &code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", RESOURCE),
        ],
        Some(&nonce),
    )
    .await
}

pub fn manage_usage() -> Result<()> {
    open_browser("https://chatgpt.com/settings/usage")
}

// Only called with the fixed usage page or the authorization URL built above.
fn open_browser(url: &str) -> Result<()> {
    let wide: Vec<u16> = url.encode_utf16().chain([0]).collect();
    // ShellExecuteW reads the null-terminated URL during the call.
    if unsafe { ShellExecuteW(null_mut(), null(), wide.as_ptr(), null(), null(), 1) } as isize <= 32
    {
        return Err("Could not open your browser".into());
    }
    Ok(())
}

pub async fn logout() -> Result<()> {
    let _lock = lock().await?;
    let mut v = read()?;
    if let Some(s) = v.session.take() {
        let revoke = async {
            let url = endpoint("revocation_endpoint").await?;
            let response = http()?
                .post(url)
                .form(&[
                    ("token", s.refresh.as_str()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", &v.client),
                ])
                .send()
                .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(response.status().as_u16() == 200)
        };
        let ok = revoke.await.unwrap_or(false);
        save(&v)?;
        if !ok {
            return Err("Signed out locally. Remote revocation unconfirmed. Disconnect Cockpit in ChatGPT settings.".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_requires_state_and_consistent_registration() {
        let path = "/auth/callback?code=c&state=s";
        assert!(callback(path, "s", "").is_err());
        assert!(callback(&format!("{path}&client_id={DYNAMIC}"), "s", "").is_err());
        assert_eq!(
            callback(&format!("{path}&client_id=issued"), "s", "").unwrap(),
            ("issued".into(), "c".into())
        );
        assert!(callback(path, "wrong", "client").is_err());
        assert!(callback(&format!("{path}&client_id=another"), "s", "client").is_err());
        assert!(callback(&format!("{path}&error=access_denied"), "s", "client").is_err());
        assert!(callback(&format!("{path}&state=s"), "s", "client").is_err());
        assert_eq!(
            callback(path, "s", "client").unwrap(),
            ("client".into(), "c".into())
        );
    }
    #[test]
    fn windows_vault_roundtrip() {
        let bytes = b"fixture".to_vec();
        let sealed = protect(bytes.clone(), true).unwrap();
        assert_ne!(sealed, bytes);
        assert_eq!(protect(sealed, false).unwrap(), bytes)
    }
}

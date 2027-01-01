//! Local Windows credentials. Neither credential names nor network origins come
//! from editable config. The UI may write or forget keys, never retrieve them.
#[cfg(windows)]
use std::time::Duration;
#[cfg(windows)]
use windows_sys::Win32::Security::Credentials::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cloud {
    Ollama,
    Go,
}

impl Cloud {
    pub const ALL: [Self; 2] = [Self::Ollama, Self::Go];

    pub fn id(self) -> &'static str {
        match self {
            Self::Ollama => "ollama-cloud",
            Self::Go => "opencode-go",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama Cloud",
            Self::Go => "OpenCode Go API",
        }
    }

    pub fn base(self) -> &'static str {
        match self {
            Self::Ollama => "https://ollama.com/v1",
            Self::Go => "https://opencode.ai/inference/go/v1",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn bound(id: &str, url: Option<&str>) -> Option<Self> {
        Self::from_id(id).filter(|p| Some(p.base()) == url.map(|u| u.trim_end_matches('/')))
    }

    #[cfg(windows)]
    fn target(self) -> Vec<u16> {
        format!("com.cockpit.desktop/api/{}\0", self.id())
            .encode_utf16()
            .collect()
    }

    #[cfg(windows)]
    pub(crate) fn read(self) -> Result<String, &'static str> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: target is NUL terminated. CredReadW owns the returned allocation
        // until CredFree. Copy only the explicitly sized blob before freeing it.
        unsafe {
            if CredReadW(self.target().as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) == 0 {
                return Err("Connect this provider in Cockpit to save a Windows credential.");
            }
            let c = &*raw;
            let value = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                None
            } else {
                let bytes =
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
                std::str::from_utf8(bytes).ok().map(str::to_owned)
            };
            CredFree(raw.cast());
            value.ok_or("Invalid saved credential. Reconnect this provider.")
        }
    }

    #[cfg(windows)]
    pub fn saved(self) -> bool {
        self.read().is_ok()
    }

    #[cfg(windows)]
    pub fn forget(self) -> Result<(), &'static str> {
        // SAFETY: target is NUL terminated and remains alive during the call.
        if unsafe { CredDeleteW(self.target().as_ptr(), CRED_TYPE_GENERIC, 0) } == 0
            && std::io::Error::last_os_error().raw_os_error() != Some(1168)
        {
            return Err("Windows could not remove the credential.");
        }
        Ok(())
    }

    #[cfg(windows)]
    fn store(self, key: &str) -> Result<(), &'static str> {
        validate(key)?;
        let mut target = self.target();
        let mut user: Vec<u16> = "Cockpit\0".encode_utf16().collect();
        // SAFETY: the zero defaults represent absent optional fields. All buffers
        // live through the synchronous CredWriteW call, which copies the blob.
        let mut c: CREDENTIALW = unsafe { std::mem::zeroed() };
        c.Type = CRED_TYPE_GENERIC;
        c.TargetName = target.as_mut_ptr();
        c.UserName = user.as_mut_ptr();
        c.Persist = CRED_PERSIST_LOCAL_MACHINE;
        c.CredentialBlob = key.as_ptr().cast_mut();
        c.CredentialBlobSize = key.len() as u32;
        if unsafe { CredWriteW(&c, 0) } == 0 {
            return Err("Windows Credential Manager could not save the key.");
        }
        Ok(())
    }

    #[cfg(windows)]
    pub async fn connect(self, key: &str) -> Result<(), &'static str> {
        let key = key.trim();
        self.catalog(key, &Default::default()).await?;
        self.store(key)?;
        if self.read()? != key {
            return Err("Could not verify the saved key. Retry setup.");
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) async fn catalog(
        self,
        key: &str,
        aliases: &crate::model_policy::RetiredAliases,
    ) -> Result<Vec<String>, &'static str> {
        validate(key)?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| "Could not start the connection check.")?;
        // Both public inference catalogs accept anonymous callers. Verify
        // account access without sending prompts or creating billable turns.
        let request = match self {
            Self::Go => client.get("https://opencode.ai/console/api/v1/models"),
            Self::Ollama => client.post("https://ollama.com/api/me"),
        };
        let response = request
            .bearer_auth(key)
            .send()
            .await
            .map_err(|_| "Could not reach the provider. Check your connection and retry.")?;
        match response.status().as_u16() {
            200 => (),
            401 | 403 => return Err("Key rejected. Check the key and model access permissions."),
            429 => return Err("Rate limited. Try again later."),
            _ => return Err("Provider unavailable. Try again later."),
        }
        let response = if self == Self::Ollama {
            let account: serde_json::Value = response
                .json()
                .await
                .map_err(|_| "Could not verify Ollama account.")?;
            if !account["id"].as_str().is_some_and(|id| !id.is_empty()) {
                return Err("Could not verify Ollama account.");
            }
            client
                .get("https://ollama.com/v1/models")
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|_| "Could not load Ollama models.")?
        } else {
            response
        };
        let body = response
            .json()
            .await
            .map_err(|_| "Invalid model catalog.")?;
        let models = self.parse(&body, aliases)?;
        if models.iter().any(|id| id.contains(key)) {
            return Err("Invalid model catalog.");
        }
        Ok(models)
    }

    fn parse(
        self,
        body: &serde_json::Value,
        aliases: &crate::model_policy::RetiredAliases,
    ) -> Result<Vec<String>, &'static str> {
        let eligible = |id: &str, model: &serde_json::Value| {
            for key in ["name", "display_name", "displayName"] {
                if let Some(label) = model[key].as_str() {
                    aliases.observe(id, label);
                }
            }
            aliases.validate(self.id(), id).is_ok()
        };
        let ids: Vec<String> = match self {
            Self::Go => body["opencode-go"]["models"].as_object()
                .ok_or("No OpenCode Go access found. Check your subscription and Models Read permission.")?
                .iter().filter(|(id, model)| eligible(id, model)).map(|(id, _)| id.clone()).collect(),
            Self::Ollama => body["data"].as_array().ok_or("Invalid Ollama Cloud catalog.")?
                .iter().filter_map(|m| m["id"].as_str().filter(|id| eligible(id, m))).map(str::to_owned).collect(),
        };
        if ids.is_empty() {
            return Err("This account has no available models.");
        }
        Ok(ids)
    }
}

fn validate(key: &str) -> Result<(), &'static str> {
    if key.is_empty() || key.len() > 2560 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Paste only the API key, without spaces or line breaks.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credentials_are_bound_to_one_provider_and_origin() {
        for p in Cloud::ALL {
            assert_eq!(Cloud::bound(p.id(), Some(p.base())), Some(p));
            for url in [
                "https://example.org",
                "https://ollama.com.evil.invalid/v1",
                "http://ollama.com/v1",
                "https://ollama.com/v1/other",
            ] {
                assert_eq!(Cloud::bound(p.id(), Some(url)), None);
            }
            assert_eq!(Cloud::bound("custom", Some(p.base())), None);
        }
    }

    #[test]
    fn reject_public_or_empty_catalogs_and_malformed_keys() {
        let aliases = Default::default();
        let list = json!({"data":[{"id":"model"}]});
        assert!(Cloud::Go.parse(&list, &aliases).is_err());
        assert!(Cloud::Go
            .parse(&json!({"opencode":{"models":{"free":{}}}}), &aliases)
            .is_err());
        assert!(Cloud::Ollama.parse(&json!({"data":[]}), &aliases).is_err());
        assert_eq!(Cloud::Ollama.parse(&list, &aliases).unwrap(), ["model"]);
        assert_eq!(
            Cloud::Go
                .parse(&json!({"opencode-go":{"models":{
                    "text":{}, "opencode-go/claude-haiku-5-5":{}, "alias":{"name":"Anthropic Sonnet"}
                }}}), &aliases)
                .unwrap(),
            ["text"]
        );
        for key in ["", "a\nb", "Bearer my-secret", &"x".repeat(2561)] {
            assert!(validate(key).is_err());
        }
    }
}

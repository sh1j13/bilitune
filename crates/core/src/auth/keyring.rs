use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::{BiliError, Result};

pub const KEYRING_LABEL: &str = "BiliMusic Bilibili Session";
pub const KEYRING_ATTRIBUTES: [(&str, &str); 2] = [
    ("application", "bilimusic"),
    ("kind", "bilibili-session"),
];

/// Sensitive Bilibili session credentials stored exclusively in the OS keyring.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCredentials {
    pub sessdata: String,
    pub bili_jct: String,
    pub dede_user_id: String,
    pub refresh_token: String,
}

impl fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredentials")
            .field("sessdata", &"<redacted>")
            .field("bili_jct", &"<redacted>")
            .field("dede_user_id", &self.dede_user_id)
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

#[async_trait]
pub trait CredentialStore: Send + Sync {
    async fn load(&self) -> Result<Option<StoredCredentials>>;
    async fn save(&self, creds: &StoredCredentials) -> Result<()>;
    async fn clear(&self) -> Result<()>;
}

/// Production credential store backed by GNOME Keyring / Secret Service via `oo7`.
#[derive(Clone, Debug, Default)]
pub struct Oo7KeyringStore;

impl Oo7KeyringStore {
    pub fn new() -> Self {
        Self
    }

    async fn open_keyring() -> Result<oo7::Keyring> {
        let keyring = oo7::Keyring::new()
            .await
            .map_err(|err| BiliError::Keyring(format!("failed to open keyring: {err}")))?;
        if keyring
            .is_locked()
            .await
            .map_err(|err| BiliError::Keyring(format!("failed to query keyring lock state: {err}")))?
        {
            keyring
                .unlock()
                .await
                .map_err(|err| BiliError::Keyring(format!("failed to unlock keyring: {err}")))?;
        }
        Ok(keyring)
    }

    fn attributes() -> HashMap<&'static str, &'static str> {
        HashMap::from(KEYRING_ATTRIBUTES)
    }
}

#[async_trait]
impl CredentialStore for Oo7KeyringStore {
    async fn load(&self) -> Result<Option<StoredCredentials>> {
        let keyring = Self::open_keyring().await?;
        let attrs = Self::attributes();
        let items = keyring
            .search_items(&attrs)
            .await
            .map_err(|err| BiliError::Keyring(format!("failed to search keyring: {err}")))?;
        let Some(item) = items.into_iter().next() else {
            return Ok(None);
        };
        if item
            .is_locked()
            .await
            .map_err(|err| BiliError::Keyring(format!("failed to query item lock state: {err}")))?
        {
            item.unlock()
                .await
                .map_err(|err| BiliError::Keyring(format!("failed to unlock keyring item: {err}")))?;
        }
        let secret = item
            .secret()
            .await
            .map_err(|err| BiliError::Keyring(format!("failed to read keyring secret: {err}")))?;
        let creds = serde_json::from_slice::<StoredCredentials>(secret.as_bytes()).map_err(|err| {
            BiliError::Keyring(format!(
                "failed to parse stored credentials at line {} column {}",
                err.line(),
                err.column()
            ))
        })?;
        Ok(Some(creds))
    }

    async fn save(&self, creds: &StoredCredentials) -> Result<()> {
        let payload = serde_json::to_string(creds)
            .map_err(|err| BiliError::Keyring(format!("failed to serialize credentials: {err}")))?;
        let keyring = Self::open_keyring().await?;
        let attrs = Self::attributes();
        keyring
            .create_item(KEYRING_LABEL, &attrs, oo7::Secret::from(payload), true)
            .await
            .map_err(|err| BiliError::Keyring(format!("failed to store credentials: {err}")))?;
        Ok(())
    }

    async fn clear(&self) -> Result<()> {
        let keyring = Self::open_keyring().await?;
        let attrs = Self::attributes();
        keyring
            .delete(&attrs)
            .await
            .map_err(|err| BiliError::Keyring(format!("failed to delete credentials: {err}")))?;
        Ok(())
    }
}

/// In-memory credential store for unit and integration tests.
#[derive(Clone, Debug, Default)]
pub struct MemoryCredentialStore {
    inner: Arc<Mutex<Option<StoredCredentials>>>,
}

impl MemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CredentialStore for MemoryCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.clone())
    }

    async fn save(&self, creds: &StoredCredentials) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(creds.clone());
        Ok(())
    }

    async fn clear(&self) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_credentials_debug_redacts_secrets() {
        let creds = StoredCredentials {
            sessdata: "secret_sess_123".into(),
            bili_jct: "secret_csrf_456".into(),
            dede_user_id: "99999".into(),
            refresh_token: "secret_rt_789".into(),
        };
        let dbg = format!("{creds:?}");
        assert!(!dbg.contains("secret_sess_123"));
        assert!(!dbg.contains("secret_csrf_456"));
        assert!(!dbg.contains("secret_rt_789"));
        assert!(dbg.contains("99999"));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn keyring_attributes_match_spec() {
        assert_eq!(
            KEYRING_ATTRIBUTES,
            [("application", "bilimusic"), ("kind", "bilibili-session")]
        );
    }

    #[tokio::test]
    async fn memory_credential_store_roundtrips_and_clears() {
        let store = MemoryCredentialStore::new();
        assert_eq!(store.load().await.unwrap(), None);

        let creds = StoredCredentials {
            sessdata: "sess_abc".into(),
            bili_jct: "csrf_def".into(),
            dede_user_id: "12345".into(),
            refresh_token: "rt_ghi".into(),
        };
        store.save(&creds).await.unwrap();
        assert_eq!(store.load().await.unwrap(), Some(creds));

        store.clear().await.unwrap();
        assert_eq!(store.load().await.unwrap(), None);
    }
}

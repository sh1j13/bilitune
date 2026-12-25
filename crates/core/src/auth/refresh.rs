use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rand_core::OsRng;
use rsa::pkcs8::DecodePublicKey;
use rsa::{Oaep, RsaPublicKey};
use serde_json::Value;
use sha2::Sha256;
use tokio::sync::Mutex;

use crate::auth::keyring::{CredentialStore, StoredCredentials};
use crate::bili::client::BiliClient;
use crate::bili::wbi::to_lower_hex;
use crate::error::{BiliError, Result};

/// Official Bilibili 1024-bit RSA public key for cookie refresh `correspondPath` encryption.
pub const BILIBILI_COOKIE_REFRESH_PUBLIC_KEY_PEM: &str = "\
-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDLgd2OAkcGVtoE3ThUREbio0Eg
Uc/prcajMKXvkCKFCWhJYJcLkcM2DKKcSeFpD/j6Boy538YXnR6VhcuUJOhH2x71
nzPjfdTcqMz7djHum0qSZA0AyCBDABUqCrfNgCiJ00Ra7GmRj+YCK1NJEuewlb40
JNrRuoEUXpabUzGB8QIDAQAB
-----END PUBLIC KEY-----";

/// Outcome of a cookie freshness check / refresh attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshOutcome {
    NotLoggedIn,
    UpToDate,
    Refreshed,
    SkippedMissingRefreshToken,
}

/// Encrypt `refresh_{timestamp_ms}` with Bilibili's RSA-OAEP (SHA-256) public key
/// and return the lowercase hexadecimal `correspondPath`.
pub fn generate_correspond_path(timestamp_ms: u64) -> Result<String> {
    let public_key = RsaPublicKey::from_public_key_pem(BILIBILI_COOKIE_REFRESH_PUBLIC_KEY_PEM)
        .map_err(|err| {
            BiliError::Internal(format!("failed to parse Bilibili RSA public key: {err}"))
        })?;
    let plaintext = format!("refresh_{timestamp_ms}");
    let padding = Oaep::new::<Sha256>();
    let mut rng = OsRng;
    let ciphertext = public_key
        .encrypt(&mut rng, padding, plaintext.as_bytes())
        .map_err(|err| {
            BiliError::Internal(format!("failed to encrypt correspondPath payload: {err}"))
        })?;
    Ok(to_lower_hex(&ciphertext))
}

/// Extract the trimmed `refresh_csrf` token from `<div id="1-name">...</div>`
/// returned by `https://www.bilibili.com/correspond/1/{correspondPath}`.
pub fn extract_refresh_csrf(html: &str) -> Result<String> {
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0usize;

    while let Some(rel_start) = lower[search_from..].find("<div") {
        let tag_start = search_from + rel_start;
        let after_div = tag_start + 4;
        let next_byte = lower.as_bytes().get(after_div).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>')) {
            search_from = after_div;
            continue;
        }

        let Some(rel_end) = lower[after_div..].find('>') else {
            break;
        };
        let tag_end = after_div + rel_end;
        let attrs = &lower[after_div..tag_end];

        if has_id_1_name(attrs) {
            let content_start = tag_end + 1;
            let Some(rel_close) = lower[content_start..].find("</div>") else {
                return Err(BiliError::Upstream(
                    "correspond page missing closing </div> for 1-name".into(),
                ));
            };
            let inner = html[content_start..content_start + rel_close].trim();
            if inner.is_empty() {
                return Err(BiliError::Upstream(
                    "correspond page contained empty refresh_csrf".into(),
                ));
            }
            return Ok(inner.to_string());
        }

        search_from = tag_end + 1;
    }

    Err(BiliError::Upstream(
        "correspond page missing <div id=\"1-name\"> element".into(),
    ))
}

fn has_id_1_name(attrs_lower: &str) -> bool {
    let bytes = attrs_lower.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &attrs_lower[name_start..i];

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            if i < bytes.len() && bytes[i] == b'/' {
                i += 1;
            }
            continue;
        }
        i += 1; // skip '='

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &attrs_lower[val_start..i];
            if i < bytes.len() {
                i += 1; // skip closing quote
            }
            val
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' {
                i += 1;
            }
            &attrs_lower[val_start..i]
        };

        if name == "id" && value == "1-name" {
            return true;
        }
    }

    false
}

/// Service that checks Bilibili cookie freshness and executes the official web
/// cookie refresh flow (`/cookie/info` -> `/correspond/1/{path}` ->
/// `/cookie/refresh` -> keyring save -> `/confirm/refresh`).
#[derive(Clone)]
pub struct CookieRefreshService {
    client: Arc<BiliClient>,
    store: Arc<dyn CredentialStore>,
    auth_epoch: Arc<AtomicU64>,
    mutation_lock: Arc<Mutex<()>>,
}

impl fmt::Debug for CookieRefreshService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CookieRefreshService")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

impl CookieRefreshService {
    pub fn new(
        client: Arc<BiliClient>,
        store: Arc<dyn CredentialStore>,
        auth_epoch: Arc<AtomicU64>,
        mutation_lock: Arc<Mutex<()>>,
    ) -> Self {
        Self {
            client,
            store,
            auth_epoch,
            mutation_lock,
        }
    }

    /// Check whether Bilibili requests a cookie refresh and, if so, rotate session
    /// cookies + `refresh_token` and persist them to the credential store.
    pub async fn check_and_refresh_if_needed(&self) -> Result<RefreshOutcome> {
        let _guard = self.mutation_lock.lock().await;

        let Some(creds) = self.store.load().await? else {
            return Ok(RefreshOutcome::NotLoggedIn);
        };
        if creds.sessdata.trim().is_empty() {
            return Ok(RefreshOutcome::NotLoggedIn);
        }

        let initial_epoch = self.auth_epoch.load(Ordering::Acquire);

        if self
            .client
            .cookie_value("SESSDATA")
            .filter(|s| !s.is_empty())
            .is_none()
        {
            self.apply_credentials(&creds);
        }

        let prior_sessdata = self
            .client
            .cookie_value("SESSDATA")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| creds.sessdata.clone());
        let prior_bili_jct = self
            .client
            .cookie_value("bili_jct")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| creds.bili_jct.clone());
        let prior_dede_user_id = self
            .client
            .cookie_value("DedeUserID")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| creds.dede_user_id.clone());

        let info_json = self
            .client
            .passport_get_json(
                "/x/passport-login/web/cookie/info",
                &[("csrf", prior_bili_jct.as_str())],
            )
            .await?;
        let info_data = BiliClient::extract_data(info_json)?;

        if info_data.get("refresh").and_then(Value::as_bool) != Some(true) {
            return Ok(RefreshOutcome::UpToDate);
        }

        if creds.refresh_token.trim().is_empty() {
            tracing::warn!(
                "Bilibili indicated cookie refresh is needed, but stored refresh_token is empty; skipping refresh"
            );
            return Ok(RefreshOutcome::SkippedMissingRefreshToken);
        }

        let timestamp = info_data
            .get("timestamp")
            .and_then(Value::as_u64)
            .ok_or_else(|| BiliError::Upstream("cookie/info missing timestamp".into()))?;
        let correspond_path = generate_correspond_path(timestamp)?;
        let html = self
            .client
            .web_get_text(&format!("/correspond/1/{correspond_path}"))
            .await?;
        let refresh_csrf = extract_refresh_csrf(&html)?;

        let refresh_result = self
            .client
            .passport_post_form_raw(
                "/x/passport-login/web/cookie/refresh",
                &[
                    ("csrf", prior_bili_jct.as_str()),
                    ("refresh_csrf", refresh_csrf.as_str()),
                    ("source", "main_web"),
                    ("refresh_token", creds.refresh_token.as_str()),
                ],
                false,
            )
            .await;

        let refresh_json = match refresh_result {
            Ok(json) => json,
            Err(err) => {
                self.restore_prior_cookies(&prior_sessdata, &prior_bili_jct, &prior_dede_user_id);
                return Err(err);
            }
        };

        let refresh_data = match BiliClient::extract_data(refresh_json) {
            Ok(data) => data,
            Err(err) => {
                self.restore_prior_cookies(&prior_sessdata, &prior_bili_jct, &prior_dede_user_id);
                return Err(err);
            }
        };

        let Some(new_refresh_token) = refresh_data
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            self.restore_prior_cookies(&prior_sessdata, &prior_bili_jct, &prior_dede_user_id);
            return Err(BiliError::Upstream(
                "cookie/refresh missing refresh_token".into(),
            ));
        };

        let Some(new_sessdata) = self
            .client
            .cookie_value("SESSDATA")
            .filter(|s| !s.is_empty())
        else {
            self.restore_prior_cookies(&prior_sessdata, &prior_bili_jct, &prior_dede_user_id);
            return Err(BiliError::Upstream(
                "cookie/refresh succeeded without SESSDATA cookie".into(),
            ));
        };

        let new_bili_jct = self
            .client
            .cookie_value("bili_jct")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| prior_bili_jct.clone());
        let new_dede_user_id = self
            .client
            .cookie_value("DedeUserID")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| prior_dede_user_id.clone());

        if self.auth_epoch.load(Ordering::Acquire) != initial_epoch {
            return Err(BiliError::Internal(
                "auth epoch changed unexpectedly during cookie refresh".into(),
            ));
        }

        let new_creds = StoredCredentials {
            sessdata: new_sessdata,
            bili_jct: new_bili_jct.clone(),
            dede_user_id: new_dede_user_id,
            refresh_token: new_refresh_token,
        };

        if let Err(err) = self.store.save(&new_creds).await {
            self.restore_prior_cookies(&prior_sessdata, &prior_bili_jct, &prior_dede_user_id);
            return Err(err);
        }

        if let Err(err) = self
            .client
            .passport_post_form_raw(
                "/x/passport-login/web/confirm/refresh",
                &[
                    ("csrf", new_bili_jct.as_str()),
                    ("refresh_token", creds.refresh_token.as_str()),
                ],
                false,
            )
            .await
        {
            tracing::warn!(
                error = %err,
                "failed to confirm Bilibili cookie refresh; refreshed session already persisted"
            );
        }

        Ok(RefreshOutcome::Refreshed)
    }

    fn apply_credentials(&self, creds: &StoredCredentials) {
        self.client.set_session_cookies([
            ("SESSDATA", creds.sessdata.as_str()),
            ("bili_jct", creds.bili_jct.as_str()),
            ("DedeUserID", creds.dede_user_id.as_str()),
        ]);
    }

    fn restore_prior_cookies(&self, sessdata: &str, bili_jct: &str, dede_user_id: &str) {
        self.client.clear_session_cookies();
        self.client.set_session_cookies([
            ("SESSDATA", sessdata),
            ("bili_jct", bili_jct),
            ("DedeUserID", dede_user_id),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::keyring::MemoryCredentialStore;
    use crate::auth::qr::QrAuthService;
    use crate::bili::client::tests::{MockResponse, spawn_mock_server};

    #[test]
    fn generate_correspond_path_produces_256_lower_hex_and_randomizes() {
        let p1 = generate_correspond_path(1_700_000_000_000).unwrap();
        let p2 = generate_correspond_path(1_700_000_000_000).unwrap();

        assert_eq!(p1.len(), 256);
        assert_eq!(p2.len(), 256);
        assert!(p1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert!(p2.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(p1, p2, "RSA-OAEP must randomize each ciphertext");
    }

    #[test]
    fn extract_refresh_csrf_handles_valid_and_invalid_html() {
        let html = r#"<!DOCTYPE html><html><body><div id="1-name">  csrf_token_abc123  </div></body></html>"#;
        assert_eq!(extract_refresh_csrf(html).unwrap(), "csrf_token_abc123");

        let html_upper = r#"<DIV class="x" ID = '1-name'>tok_upper</DIV>"#;
        assert_eq!(extract_refresh_csrf(html_upper).unwrap(), "tok_upper");

        let html_empty = r#"<html><body><div id="1-name">   </div></body></html>"#;
        assert!(matches!(
            extract_refresh_csrf(html_empty),
            Err(BiliError::Upstream(_))
        ));

        let html_missing = r#"<html><body><div id="other">nope</div></body></html>"#;
        assert!(matches!(
            extract_refresh_csrf(html_missing),
            Err(BiliError::Upstream(_))
        ));
    }

    #[tokio::test]
    async fn check_and_refresh_returns_not_logged_in_when_store_empty() {
        let (base, recorded) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "should not be called".into(),
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(base.clone(), base.clone(), base).unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        let qr = QrAuthService::new(Arc::clone(&client), store.clone());
        let (epoch, lock) = qr.shared_sync();
        let svc = CookieRefreshService::new(client, store, epoch, lock);

        assert_eq!(
            svc.check_and_refresh_if_needed().await.unwrap(),
            RefreshOutcome::NotLoggedIn
        );
        assert!(recorded.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn check_and_refresh_returns_up_to_date_when_refresh_false() {
        let (passport_base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/web/cookie/info?csrf=csrf_old ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"refresh":false,"timestamp":1700000000000}}"#.into(),
                }
            } else {
                MockResponse {
                    status: 500,
                    headers: vec![],
                    body: "unexpected".into(),
                }
            }
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                passport_base.clone(),
                passport_base.clone(),
                passport_base,
            )
            .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .save(&StoredCredentials {
                sessdata: "sess_old".into(),
                bili_jct: "csrf_old".into(),
                dede_user_id: "12345".into(),
                refresh_token: "rt_old".into(),
            })
            .await
            .unwrap();
        let qr = QrAuthService::new(Arc::clone(&client), store.clone());
        let (epoch, lock) = qr.shared_sync();
        let svc = CookieRefreshService::new(client, store, epoch, lock);

        assert_eq!(
            svc.check_and_refresh_if_needed().await.unwrap(),
            RefreshOutcome::UpToDate
        );
        assert_eq!(recorded.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn check_and_refresh_skips_when_refresh_token_is_empty() {
        let (passport_base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/web/cookie/info?csrf=csrf_old ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"refresh":true,"timestamp":1700000000000}}"#.into(),
                }
            } else {
                MockResponse {
                    status: 500,
                    headers: vec![],
                    body: "should not proceed without refresh_token".into(),
                }
            }
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                passport_base.clone(),
                passport_base.clone(),
                passport_base,
            )
            .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .save(&StoredCredentials {
                sessdata: "sess_old".into(),
                bili_jct: "csrf_old".into(),
                dede_user_id: "12345".into(),
                refresh_token: "".into(),
            })
            .await
            .unwrap();
        let qr = QrAuthService::new(Arc::clone(&client), store.clone());
        let (epoch, lock) = qr.shared_sync();
        let svc = CookieRefreshService::new(client, store, epoch, lock);

        assert_eq!(
            svc.check_and_refresh_if_needed().await.unwrap(),
            RefreshOutcome::SkippedMissingRefreshToken
        );
        assert_eq!(recorded.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn check_and_refresh_executes_full_flow_and_updates_client_and_store() {
        let (www_base, www_reqs) = spawn_mock_server(|req, _| {
            if req.request_line.starts_with("GET /correspond/1/") {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"<html><body><div id="1-name">rc_from_html</div></body></html>"#.into(),
                }
            } else {
                MockResponse {
                    status: 404,
                    headers: vec![],
                    body: "not found".into(),
                }
            }
        })
        .await;

        let (passport_base, passport_reqs) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/web/cookie/info?csrf=csrf_old ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"refresh":true,"timestamp":1700000123456}}"#.into(),
                }
            } else if req
                .request_line
                .starts_with("POST /x/passport-login/web/cookie/refresh ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![
                        ("Set-Cookie", "SESSDATA=sess_new; Path=/; HttpOnly".into()),
                        ("Set-Cookie", "bili_jct=csrf_new; Path=/".into()),
                        ("Set-Cookie", "DedeUserID=12345; Path=/".into()),
                    ],
                    body: r#"{"code":0,"data":{"status":0,"refresh_token":"rt_new"}}"#.into(),
                }
            } else if req
                .request_line
                .starts_with("POST /x/passport-login/web/confirm/refresh ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"message":"0"}"#.into(),
                }
            } else {
                MockResponse {
                    status: 500,
                    headers: vec![],
                    body: format!("unexpected request: {}", req.request_line),
                }
            }
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                passport_base.clone(),
                www_base,
                passport_base,
            )
            .unwrap(),
        );
        client.set_session_cookies([
            ("buvid3", "keep_buvid3"),
            ("SESSDATA", "sess_old"),
            ("bili_jct", "csrf_old"),
            ("DedeUserID", "12345"),
        ]);

        let store = Arc::new(MemoryCredentialStore::new());
        store
            .save(&StoredCredentials {
                sessdata: "sess_old".into(),
                bili_jct: "csrf_old".into(),
                dede_user_id: "12345".into(),
                refresh_token: "rt_old".into(),
            })
            .await
            .unwrap();

        let qr = QrAuthService::new(Arc::clone(&client), store.clone());
        let (epoch, lock) = qr.shared_sync();
        let svc = CookieRefreshService::new(Arc::clone(&client), store.clone(), epoch, lock);

        let outcome = svc.check_and_refresh_if_needed().await.unwrap();
        assert_eq!(outcome, RefreshOutcome::Refreshed);

        // Verify updated BiliClient cookies & preserved device cookie.
        assert_eq!(client.cookie_value("SESSDATA").as_deref(), Some("sess_new"));
        assert_eq!(client.cookie_value("bili_jct").as_deref(), Some("csrf_new"));
        assert_eq!(client.cookie_value("DedeUserID").as_deref(), Some("12345"));
        assert_eq!(
            client.cookie_value("buvid3").as_deref(),
            Some("keep_buvid3")
        );

        // Verify updated CredentialStore.
        assert_eq!(
            store.load().await.unwrap(),
            Some(StoredCredentials {
                sessdata: "sess_new".into(),
                bili_jct: "csrf_new".into(),
                dede_user_id: "12345".into(),
                refresh_token: "rt_new".into(),
            })
        );

        // Verify all 4 endpoints were hit with expected payloads.
        let www_log = www_reqs.lock().unwrap();
        assert_eq!(www_log.len(), 1);
        let correspond_path = www_log[0]
            .request_line
            .strip_prefix("GET /correspond/1/")
            .and_then(|s| s.split_whitespace().next())
            .unwrap();
        assert_eq!(correspond_path.len(), 256);

        let passport_log = passport_reqs.lock().unwrap();
        assert_eq!(passport_log.len(), 3);
        assert!(
            passport_log[0]
                .request_line
                .starts_with("GET /x/passport-login/web/cookie/info?csrf=csrf_old ")
        );
        assert!(
            passport_log[1]
                .request_line
                .starts_with("POST /x/passport-login/web/cookie/refresh ")
        );
        assert_eq!(
            passport_log[1].body,
            "csrf=csrf_old&refresh_csrf=rc_from_html&source=main_web&refresh_token=rt_old"
        );
        assert!(
            passport_log[2]
                .request_line
                .starts_with("POST /x/passport-login/web/confirm/refresh ")
        );
        assert_eq!(passport_log[2].body, "csrf=csrf_new&refresh_token=rt_old");
        assert!(
            passport_log[2]
                .headers
                .get("cookie")
                .unwrap()
                .contains("SESSDATA=sess_new")
        );
    }

    struct FailingSaveCredentialStore {
        creds: StoredCredentials,
    }

    #[async_trait::async_trait]
    impl CredentialStore for FailingSaveCredentialStore {
        async fn load(&self) -> Result<Option<StoredCredentials>> {
            Ok(Some(self.creds.clone()))
        }

        async fn save(&self, _creds: &StoredCredentials) -> Result<()> {
            Err(BiliError::Keyring("keyring write failed".into()))
        }

        async fn clear(&self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn keyring_save_failure_rolls_back_client_session_cookies() {
        let (www_base, _) = spawn_mock_server(|req, _| {
            if req.request_line.starts_with("GET /correspond/1/") {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"<div id="1-name">rc_rollback</div>"#.into(),
                }
            } else {
                MockResponse {
                    status: 404,
                    headers: vec![],
                    body: "not found".into(),
                }
            }
        })
        .await;

        let (passport_base, passport_reqs) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/web/cookie/info?")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"refresh":true,"timestamp":1700000123456}}"#.into(),
                }
            } else if req
                .request_line
                .starts_with("POST /x/passport-login/web/cookie/refresh ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![
                        ("Set-Cookie", "SESSDATA=sess_new; Path=/; HttpOnly".into()),
                        ("Set-Cookie", "bili_jct=csrf_new; Path=/".into()),
                        ("Set-Cookie", "DedeUserID=99999; Path=/".into()),
                    ],
                    body: r#"{"code":0,"data":{"status":0,"refresh_token":"rt_new"}}"#.into(),
                }
            } else {
                MockResponse {
                    status: 500,
                    headers: vec![],
                    body: "confirm/refresh must not be called on save failure".into(),
                }
            }
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                passport_base.clone(),
                www_base,
                passport_base,
            )
            .unwrap(),
        );
        client.set_session_cookies([
            ("buvid3", "keep_buvid3"),
            ("SESSDATA", "sess_prior"),
            ("bili_jct", "csrf_prior"),
            ("DedeUserID", "12345"),
        ]);

        let store = Arc::new(FailingSaveCredentialStore {
            creds: StoredCredentials {
                sessdata: "sess_prior".into(),
                bili_jct: "csrf_prior".into(),
                dede_user_id: "12345".into(),
                refresh_token: "rt_prior".into(),
            },
        });
        let qr = QrAuthService::new(Arc::clone(&client), store.clone());
        let (epoch, lock) = qr.shared_sync();
        let svc = CookieRefreshService::new(Arc::clone(&client), store, epoch, lock);

        let err = svc.check_and_refresh_if_needed().await;
        assert!(matches!(err, Err(BiliError::Keyring(_))));

        // Client session cookies must be rolled back to prior values.
        assert_eq!(
            client.cookie_value("SESSDATA").as_deref(),
            Some("sess_prior")
        );
        assert_eq!(
            client.cookie_value("bili_jct").as_deref(),
            Some("csrf_prior")
        );
        assert_eq!(client.cookie_value("DedeUserID").as_deref(), Some("12345"));
        assert_eq!(
            client.cookie_value("buvid3").as_deref(),
            Some("keep_buvid3")
        );
        // confirm/refresh must not have been called.
        assert_eq!(passport_reqs.lock().unwrap().len(), 2);
    }
}

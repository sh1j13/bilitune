use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::Mutex;

use crate::auth::keyring::{CredentialStore, StoredCredentials};
use crate::bili::client::BiliClient;
use crate::error::{BiliError, Result};
use crate::models::{AuthStatus, QrLoginInfo, QrPollStatus};

/// Bilibili web QR-code login, session restore, and server-confirmed logout service.
#[derive(Clone)]
pub struct QrAuthService {
    client: Arc<BiliClient>,
    store: Arc<dyn CredentialStore>,
    auth_epoch: Arc<AtomicU64>,
    mutation_lock: Arc<Mutex<()>>,
}

impl fmt::Debug for QrAuthService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QrAuthService")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

impl QrAuthService {
    pub fn new(client: Arc<BiliClient>, store: Arc<dyn CredentialStore>) -> Self {
        Self {
            client,
            store,
            auth_epoch: Arc::new(AtomicU64::new(0)),
            mutation_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Monotonic epoch bumped whenever login or logout completes locally.
    pub fn auth_epoch(&self) -> u64 {
        self.auth_epoch.load(Ordering::Acquire)
    }

    /// Shared epoch counter and mutation lock for coordinating sibling auth flows
    /// (such as SMS login) with session restore and logout.
    pub fn shared_sync(&self) -> (Arc<AtomicU64>, Arc<Mutex<()>>) {
        (Arc::clone(&self.auth_epoch), Arc::clone(&self.mutation_lock))
    }

    /// Request a new web QR login code from `passport.bilibili.com`.
    pub async fn generate(&self) -> Result<QrLoginInfo> {
        let json = self
            .client
            .passport_get_json("/x/passport-login/web/qrcode/generate", &[])
            .await?;
        let data = BiliClient::extract_data(json)?;
        let url = required_non_empty_str(&data, "url", "qrcode/generate")?;
        let qrcode_key = required_non_empty_str(&data, "qrcode_key", "qrcode/generate")?;
        Ok(QrLoginInfo { url, qrcode_key })
    }

    /// Poll QR login status once; persists session cookies and `refresh_token` on success.
    pub async fn poll(&self, qrcode_key: &str) -> Result<QrPollStatus> {
        let key = qrcode_key.trim();
        if key.is_empty() {
            return Err(BiliError::InvalidArgument(
                "qrcode_key must not be empty".into(),
            ));
        }
        let json = self
            .client
            .passport_get_json("/x/passport-login/web/qrcode/poll", &[("qrcode_key", key)])
            .await?;
        let data = BiliClient::extract_data(json)?;
        let code = data
            .get("code")
            .and_then(Value::as_i64)
            .and_then(|c| i32::try_from(c).ok())
            .unwrap_or(-1);
        let status = QrPollStatus::from_code(code);

        if status == QrPollStatus::Success {
            let _guard = self.mutation_lock.lock().await;
            self.auth_epoch.fetch_add(1, Ordering::AcqRel);
            let sessdata = self
                .client
                .cookie_value("SESSDATA")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    BiliError::Upstream("QR login succeeded without SESSDATA cookie".into())
                })?;
            let bili_jct = self.client.cookie_value("bili_jct").unwrap_or_default();
            let dede_user_id = self.client.cookie_value("DedeUserID").unwrap_or_default();
            let refresh_token = data
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();

            let creds = StoredCredentials {
                sessdata,
                bili_jct,
                dede_user_id,
                refresh_token,
            };
            if let Err(err) = self.store.save(&creds).await {
                self.client.clear_session_cookies();
                return Err(err);
            }
        }

        Ok(status)
    }

    /// Restore credentials from the keyring and validate them via `/x/web-interface/nav`.
    ///
    /// Clears local cookies and stored credentials only when the server explicitly rejects
    /// the session (`code: -101` or `isLogin != true`), preserving them on transient errors.
    pub async fn restore_session(&self) -> Result<AuthStatus> {
        let epoch = self.auth_epoch();
        Ok(self
            .restore_session_for_epoch(epoch)
            .await?
            .unwrap_or_default())
    }

    /// Restore credentials only if `auth_epoch()` still equals `expected_epoch`.
    ///
    /// Returns `Ok(None)` without mutating cookies or the credential store if a newer
    /// login or logout bumped the epoch while validation was in flight.
    pub async fn restore_session_for_epoch(
        &self,
        expected_epoch: u64,
    ) -> Result<Option<AuthStatus>> {
        let Some(creds) = self.store.load().await? else {
            return if self.auth_epoch() == expected_epoch {
                Ok(Some(AuthStatus::default()))
            } else {
                Ok(None)
            };
        };

        {
            let _guard = self.mutation_lock.lock().await;
            if self.auth_epoch() != expected_epoch {
                return Ok(None);
            }
            if creds.sessdata.is_empty() {
                self.client.clear_session_cookies();
                self.store.clear().await?;
                return Ok(Some(AuthStatus::default()));
            }
            self.apply_credentials(&creds);
        }

        let json = match self
            .client
            .get_json("/x/web-interface/nav", &[], false)
            .await
        {
            Ok(json) => json,
            Err(BiliError::NotAuthenticated(_)) => {
                let _guard = self.mutation_lock.lock().await;
                if self.auth_epoch() != expected_epoch {
                    return Ok(None);
                }
                if self.client.cookie_value("SESSDATA").as_deref() == Some(creds.sessdata.as_str())
                {
                    self.client.clear_session_cookies();
                }
                self.store.clear().await?;
                return Ok(Some(AuthStatus::default()));
            }
            Err(err) => return Err(err),
        };

        let data = BiliClient::extract_data(json)?;
        if data.get("isLogin").and_then(Value::as_bool) != Some(true) {
            let _guard = self.mutation_lock.lock().await;
            if self.auth_epoch() != expected_epoch {
                return Ok(None);
            }
            if self.client.cookie_value("SESSDATA").as_deref() == Some(creds.sessdata.as_str()) {
                self.client.clear_session_cookies();
            }
            self.store.clear().await?;
            return Ok(Some(AuthStatus::default()));
        }

        if self.auth_epoch() != expected_epoch {
            return Ok(None);
        }

        Ok(Some(nav_data_to_auth_status(&data, &creds.dede_user_id)))
    }

    /// Log out on `passport.bilibili.com/login/exit/v2` (`biliCSRF`) before clearing
    /// local session cookies and the credential store.
    ///
    /// When no session exists locally (neither cookie jar nor store), returns `Ok(())`
    /// without calling the remote endpoint. If the remote endpoint reports
    /// [`BiliError::NotAuthenticated`] (`code: -101`), treats the session as already
    /// invalidated server-side and clears local state; all other errors fail closed.
    pub async fn logout(&self) -> Result<()> {
        if self
            .client
            .cookie_value("SESSDATA")
            .filter(|s| !s.is_empty())
            .is_none()
        {
            match self.store.load().await? {
                Some(creds) if !creds.sessdata.is_empty() => {
                    self.apply_credentials(&creds);
                }
                _ => {
                    let _guard = self.mutation_lock.lock().await;
                    self.auth_epoch.fetch_add(1, Ordering::AcqRel);
                    self.client.clear_session_cookies();
                    return Ok(());
                }
            }
        }

        let csrf = self.client.cookie_value("bili_jct").unwrap_or_default();
        match self
            .client
            .passport_post_form_raw("/login/exit/v2", &[("biliCSRF", csrf.as_str())], false)
            .await
        {
            Ok(_) | Err(BiliError::NotAuthenticated(_)) => {}
            Err(err) => return Err(err),
        }

        let _guard = self.mutation_lock.lock().await;
        self.auth_epoch.fetch_add(1, Ordering::AcqRel);
        self.client.clear_session_cookies();
        self.store.clear().await?;
        Ok(())
    }

    fn apply_credentials(&self, creds: &StoredCredentials) {
        self.client.set_session_cookies([
            ("SESSDATA", creds.sessdata.as_str()),
            ("bili_jct", creds.bili_jct.as_str()),
            ("DedeUserID", creds.dede_user_id.as_str()),
        ]);
    }
}

pub(crate) fn nav_data_to_auth_status(data: &Value, fallback_uid: &str) -> AuthStatus {
    let uid = parse_uid(data, fallback_uid);
    let username = data
        .get("uname")
        .or_else(|| data.pointer("/member/uname"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let avatar_url = data
        .get("face")
        .or_else(|| data.pointer("/member/face"))
        .and_then(Value::as_str)
        .and_then(normalize_avatar_url);

    AuthStatus {
        logged_in: true,
        uid,
        username,
        avatar_url,
        degraded_reason: None,
    }
}

pub(crate) fn required_non_empty_str(data: &Value, field: &str, context: &str) -> Result<String> {
    data.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| BiliError::Upstream(format!("{context} missing {field}")))
}

fn parse_uid(data: &Value, fallback: &str) -> Option<String> {
    let from_nav = data
        .get("mid")
        .or_else(|| data.pointer("/member/mid"))
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64().filter(|&id| id > 0).map(|id| id.to_string()),
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        });
    from_nav.or_else(|| (!fallback.is_empty()).then(|| fallback.to_string()))
}

fn normalize_avatar_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("//") {
        Some(format!("https:{trimmed}"))
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::keyring::{MemoryCredentialStore, StoredCredentials};
    use crate::bili::client::tests::{MockResponse, spawn_mock_server};
    use crate::error::BiliError;

    #[test]
    fn qr_poll_status_maps_bilibili_codes() {
        assert_eq!(QrPollStatus::from_code(86101), QrPollStatus::Waiting);
        assert_eq!(QrPollStatus::from_code(86090), QrPollStatus::Scanned);
        assert_eq!(QrPollStatus::from_code(0), QrPollStatus::Success);
        assert_eq!(QrPollStatus::from_code(86038), QrPollStatus::Expired);
    }

    #[tokio::test]
    async fn generate_calls_passport_endpoint_and_returns_info() {
        let (api_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "api should not be called".into(),
        })
        .await;
        let (passport_base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/web/qrcode/generate ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"url":"https://passport.bilibili.com/h5-app/passport/login/scan?qrcode_key=abc","qrcode_key":"key_123"}}"#.into(),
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
            BiliClient::with_test_passport_endpoint(api_base.clone(), api_base, passport_base)
                .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        let svc = QrAuthService::new(client, store);

        let info = svc.generate().await.unwrap();
        assert_eq!(info.qrcode_key, "key_123");
        assert!(info.url.contains("qrcode_key=abc"));
        assert_eq!(recorded.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn poll_waiting_scanned_expired_do_not_persist_credentials() {
        let codes = [
            (86101, QrPollStatus::Waiting),
            (86090, QrPollStatus::Scanned),
            (86038, QrPollStatus::Expired),
        ];

        for (code, expected) in codes {
            let (passport_base, recorded) = spawn_mock_server(move |_, _| MockResponse {
                status: 200,
                headers: vec![],
                body: format!(
                    r#"{{"code":0,"data":{{"code":{code},"refresh_token":"","url":""}}}}"#
                ),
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
            let svc = QrAuthService::new(client, store.clone());

            let status = svc.poll("qr_key_1").await.unwrap();
            assert_eq!(status, expected);
            assert_eq!(store.load().await.unwrap(), None);

            let reqs = recorded.lock().unwrap();
            assert!(
                reqs[0]
                    .request_line
                    .starts_with("GET /x/passport-login/web/qrcode/poll?qrcode_key=qr_key_1 ")
            );
        }
    }

    #[tokio::test]
    async fn poll_success_persists_cookies_and_refresh_token() {
        let (passport_base, _) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/web/qrcode/poll?qrcode_key=ok_key ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![
                        ("Set-Cookie", "SESSDATA=sess_live; Path=/; HttpOnly".into()),
                        ("Set-Cookie", "bili_jct=csrf_live; Path=/".into()),
                        ("Set-Cookie", "DedeUserID=777888; Path=/".into()),
                    ],
                    body: r#"{"code":0,"data":{"code":0,"refresh_token":"rt_live","url":"https://www.bilibili.com"}}"#.into(),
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
        let svc = QrAuthService::new(client.clone(), store.clone());

        let status = svc.poll("ok_key").await.unwrap();
        assert_eq!(status, QrPollStatus::Success);
        assert_eq!(client.cookie_value("SESSDATA").as_deref(), Some("sess_live"));
        assert_eq!(client.cookie_value("bili_jct").as_deref(), Some("csrf_live"));
        assert_eq!(
            client.cookie_value("DedeUserID").as_deref(),
            Some("777888")
        );
        assert_eq!(
            store.load().await.unwrap(),
            Some(StoredCredentials {
                sessdata: "sess_live".into(),
                bili_jct: "csrf_live".into(),
                dede_user_id: "777888".into(),
                refresh_token: "rt_live".into(),
            })
        );
    }

    #[tokio::test]
    async fn restore_session_validates_with_nav_and_handles_invalid_session() {
        let (api_base, recorded) = spawn_mock_server(|req, _| {
            let cookie = req
                .headers
                .get("cookie")
                .map(String::as_str)
                .unwrap_or_default();
            if cookie.contains("SESSDATA=valid_sess") {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"isLogin":true,"mid":4242,"uname":"bili_user","face":"//i0.hdslb.com/bfs/face/avatar.jpg"}}"#.into(),
                }
            } else {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":-101,"message":"账号未登录"}"#.into(),
                }
            }
        })
        .await;

        // 1. Empty store returns logged_out without hitting network.
        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                api_base.clone(),
                api_base.clone(),
                api_base.clone(),
            )
            .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        let svc = QrAuthService::new(client.clone(), store.clone());
        let empty = svc.restore_session().await.unwrap();
        assert!(!empty.logged_in);
        assert_eq!(recorded.lock().unwrap().len(), 0);

        // 2. Valid stored session populates client cookies and returns AuthStatus.
        store
            .save(&StoredCredentials {
                sessdata: "valid_sess".into(),
                bili_jct: "valid_csrf".into(),
                dede_user_id: "4242".into(),
                refresh_token: "valid_rt".into(),
            })
            .await
            .unwrap();
        let restored = svc.restore_session().await.unwrap();
        assert_eq!(
            restored,
            AuthStatus {
                logged_in: true,
                uid: Some("4242".into()),
                username: Some("bili_user".into()),
                avatar_url: Some("https://i0.hdslb.com/bfs/face/avatar.jpg".into()),
                degraded_reason: None,
            }
        );

        // 3. Invalidated session (-101) clears cookies and credential store.
        store
            .save(&StoredCredentials {
                sessdata: "expired_sess".into(),
                bili_jct: "expired_csrf".into(),
                dede_user_id: "4242".into(),
                refresh_token: "expired_rt".into(),
            })
            .await
            .unwrap();
        let expired = svc.restore_session().await.unwrap();
        assert!(!expired.logged_in);
        assert_eq!(client.cookie_value("SESSDATA"), None);
        assert_eq!(store.load().await.unwrap(), None);
    }

    #[tokio::test]
    async fn restore_session_preserves_store_on_network_error() {
        let (api_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "boom".into(),
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                api_base.clone(),
                api_base.clone(),
                api_base,
            )
            .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        let creds = StoredCredentials {
            sessdata: "keep_sess".into(),
            bili_jct: "keep_csrf".into(),
            dede_user_id: "1".into(),
            refresh_token: "keep_rt".into(),
        };
        store.save(&creds).await.unwrap();
        let svc = QrAuthService::new(client, store.clone());

        let err = svc.restore_session().await;
        assert!(matches!(err, Err(BiliError::Network(_))));
        assert_eq!(store.load().await.unwrap(), Some(creds));
    }

    #[tokio::test]
    async fn logout_calls_exit_v2_with_bili_csrf_and_clears_only_on_success() {
        let (api_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "api should not be called".into(),
        })
        .await;

        // Failure case: server rejects logout -> local cookies and store MUST remain intact.
        let (fail_passport, fail_reqs) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "exit failed".into(),
        })
        .await;
        let client_fail = Arc::new(
            BiliClient::with_test_passport_endpoint(
                api_base.clone(),
                api_base.clone(),
                fail_passport,
            )
            .unwrap(),
        );
        let creds = StoredCredentials {
            sessdata: "sess_out".into(),
            bili_jct: "csrf_out".into(),
            dede_user_id: "100".into(),
            refresh_token: "rt_out".into(),
        };
        client_fail.set_session_cookies([
            ("buvid3", "keep_device"),
            ("SESSDATA", "sess_out"),
            ("bili_jct", "csrf_out"),
            ("DedeUserID", "100"),
        ]);
        let store_fail = Arc::new(MemoryCredentialStore::new());
        store_fail.save(&creds).await.unwrap();
        let svc_fail = QrAuthService::new(client_fail.clone(), store_fail.clone());

        assert!(svc_fail.logout().await.is_err());
        assert_eq!(
            client_fail.cookie_value("SESSDATA").as_deref(),
            Some("sess_out")
        );
        assert_eq!(store_fail.load().await.unwrap(), Some(creds.clone()));
        {
            let reqs = fail_reqs.lock().unwrap();
            let req = &reqs[0];
            assert!(req.request_line.starts_with("POST /login/exit/v2 "));
            assert_eq!(req.body, "biliCSRF=csrf_out");
            assert!(!req.body.contains("&csrf="));
        }

        // Success case: clears session cookies (preserves device cookies) and keyring store.
        let (ok_passport, ok_reqs) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![],
            body: r#"{"code":0,"status":true,"data":{"redirectUrl":"https://www.bilibili.com"}}"#
                .into(),
        })
        .await;
        let client_ok = Arc::new(
            BiliClient::with_test_passport_endpoint(api_base.clone(), api_base, ok_passport)
                .unwrap(),
        );
        client_ok.set_session_cookies([("buvid3", "keep_device")]);
        let store_ok = Arc::new(MemoryCredentialStore::new());
        store_ok.save(&creds).await.unwrap();
        let svc_ok = QrAuthService::new(client_ok.clone(), store_ok.clone());

        // Logout when credentials are only in store (not yet loaded in jar) still logs out server-side.
        svc_ok.logout().await.unwrap();
        assert_eq!(client_ok.cookie_value("SESSDATA"), None);
        assert_eq!(client_ok.cookie_value("bili_jct"), None);
        assert_eq!(
            client_ok.cookie_value("buvid3").as_deref(),
            Some("keep_device")
        );
        assert_eq!(store_ok.load().await.unwrap(), None);
        {
            let reqs = ok_reqs.lock().unwrap();
            let ok_req = &reqs[0];
            assert!(ok_req.request_line.starts_with("POST /login/exit/v2 "));
            assert_eq!(ok_req.body, "biliCSRF=csrf_out");
            assert!(
                ok_req
                    .headers
                    .get("cookie")
                    .unwrap()
                    .contains("SESSDATA=sess_out")
            );
        }

        // Calling logout again when already unauthenticated succeeds without hitting server.
        svc_ok.logout().await.unwrap();
        assert_eq!(ok_reqs.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn poll_rejects_empty_key_and_missing_sessdata_on_success() {
        let (passport_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![],
            body: r#"{"code":0,"data":{"code":0,"refresh_token":"rt_only","url":""}}"#.into(),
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
        let svc = QrAuthService::new(client, store.clone());

        assert!(matches!(
            svc.poll("   ").await,
            Err(BiliError::InvalidArgument(_))
        ));
        assert!(matches!(
            svc.poll("missing_cookie_key").await,
            Err(BiliError::Upstream(_))
        ));
        assert_eq!(store.load().await.unwrap(), None);
    }

    #[tokio::test]
    async fn restore_session_clears_store_when_is_login_is_false() {
        let (api_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![],
            body: r#"{"code":0,"data":{"isLogin":false}}"#.into(),
        })
        .await;
        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                api_base.clone(),
                api_base.clone(),
                api_base,
            )
            .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .save(&StoredCredentials {
                sessdata: "stale_sess".into(),
                bili_jct: "stale_csrf".into(),
                dede_user_id: "1".into(),
                refresh_token: "stale_rt".into(),
            })
            .await
            .unwrap();
        let svc = QrAuthService::new(client.clone(), store.clone());

        let status = svc.restore_session().await.unwrap();
        assert!(!status.logged_in);
        assert_eq!(client.cookie_value("SESSDATA"), None);
        assert_eq!(store.load().await.unwrap(), None);
    }

    struct FailingSaveStore;

    #[async_trait::async_trait]
    impl CredentialStore for FailingSaveStore {
        async fn load(&self) -> Result<Option<StoredCredentials>> {
            Ok(None)
        }

        async fn save(&self, _creds: &StoredCredentials) -> Result<()> {
            Err(BiliError::Keyring("keyring locked".into()))
        }

        async fn clear(&self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn poll_success_clears_session_cookies_when_store_save_fails() {
        let (passport_base, _) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/web/qrcode/poll?qrcode_key=ok_key ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![
                        ("Set-Cookie", "SESSDATA=sess_live; Path=/; HttpOnly".into()),
                        ("Set-Cookie", "bili_jct=csrf_live; Path=/".into()),
                        ("Set-Cookie", "DedeUserID=777888; Path=/".into()),
                    ],
                    body: r#"{"code":0,"data":{"code":0,"refresh_token":"rt_live","url":"https://www.bilibili.com"}}"#.into(),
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
        client.set_session_cookies([("buvid3", "keep_device")]);
        let store = Arc::new(FailingSaveStore);
        let svc = QrAuthService::new(client.clone(), store);

        let err = svc.poll("ok_key").await;
        assert!(matches!(err, Err(BiliError::Keyring(_))));
        assert_eq!(client.cookie_value("SESSDATA"), None);
        assert_eq!(client.cookie_value("bili_jct"), None);
        assert_eq!(client.cookie_value("DedeUserID"), None);
        assert_eq!(client.cookie_value("buvid3").as_deref(), Some("keep_device"));
    }

    #[tokio::test]
    async fn logout_clears_local_session_on_remote_not_authenticated() {
        let (api_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "api should not be called".into(),
        })
        .await;
        let (passport_base, recorded) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![],
            body: r#"{"code":-101,"message":"账号未登录"}"#.into(),
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(api_base.clone(), api_base, passport_base)
                .unwrap(),
        );
        let creds = StoredCredentials {
            sessdata: "expired_sess".into(),
            bili_jct: "expired_csrf".into(),
            dede_user_id: "100".into(),
            refresh_token: "expired_rt".into(),
        };
        client.set_session_cookies([
            ("buvid3", "keep_device"),
            ("SESSDATA", "expired_sess"),
            ("bili_jct", "expired_csrf"),
            ("DedeUserID", "100"),
        ]);
        let store = Arc::new(MemoryCredentialStore::new());
        store.save(&creds).await.unwrap();
        let svc = QrAuthService::new(client.clone(), store.clone());

        svc.logout().await.unwrap();
        assert_eq!(recorded.lock().unwrap().len(), 1);
        assert_eq!(client.cookie_value("SESSDATA"), None);
        assert_eq!(client.cookie_value("bili_jct"), None);
        assert_eq!(client.cookie_value("buvid3").as_deref(), Some("keep_device"));
        assert_eq!(store.load().await.unwrap(), None);
    }

    #[tokio::test]
    async fn stale_restore_session_does_not_wipe_newer_qr_login() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio::sync::Notify;

        let nav_entered = Arc::new(Notify::new());
        let nav_release = Arc::new(Notify::new());
        let nav_entered_srv = Arc::clone(&nav_entered);
        let nav_release_srv = Arc::clone(&nav_release);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let api_base = format!("http://{addr}");

        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            nav_entered_srv.notify_one();
            nav_release_srv.notified().await;
            let body = r#"{"code":-101,"message":"expired"}"#;
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(raw.as_bytes()).await;
        });

        let (passport_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![
                ("Set-Cookie", "SESSDATA=new_sess; Path=/; HttpOnly".into()),
                ("Set-Cookie", "bili_jct=new_csrf; Path=/".into()),
                ("Set-Cookie", "DedeUserID=999; Path=/".into()),
            ],
            body: r#"{"code":0,"data":{"code":0,"refresh_token":"new_rt","url":"https://www.bilibili.com"}}"#.into(),
        })
        .await;

        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(api_base.clone(), api_base, passport_base)
                .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .save(&StoredCredentials {
                sessdata: "expired_sess".into(),
                bili_jct: "expired_csrf".into(),
                dede_user_id: "1".into(),
                refresh_token: "expired_rt".into(),
            })
            .await
            .unwrap();
        let svc = QrAuthService::new(client.clone(), store.clone());
        let initial_epoch = svc.auth_epoch();

        let restore_svc = svc.clone();
        let restore_task =
            tokio::spawn(async move { restore_svc.restore_session_for_epoch(initial_epoch).await });

        nav_entered.notified().await;

        // While /nav is stalled, user completes QR login.
        let status = svc.poll("fresh_key").await.unwrap();
        assert_eq!(status, QrPollStatus::Success);
        assert!(svc.auth_epoch() > initial_epoch);

        // Now let the stale /nav return -101.
        nav_release.notify_one();
        let restore_res = restore_task.await.unwrap().unwrap();
        assert_eq!(restore_res, None);

        // New login cookies and stored credentials must remain intact.
        assert_eq!(client.cookie_value("SESSDATA").as_deref(), Some("new_sess"));
        assert_eq!(client.cookie_value("bili_jct").as_deref(), Some("new_csrf"));
        assert_eq!(
            store.load().await.unwrap(),
            Some(StoredCredentials {
                sessdata: "new_sess".into(),
                bili_jct: "new_csrf".into(),
                dede_user_id: "999".into(),
                refresh_token: "new_rt".into(),
            })
        );
    }
}

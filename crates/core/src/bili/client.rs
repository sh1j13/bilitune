use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, ORIGIN, REFERER,
    SET_COOKIE, USER_AGENT as HDR_USER_AGENT,
};
use reqwest::{Method, Response, StatusCode, Url};
use serde_json::Value;
use sha2::Sha256;
use tokio::sync::Mutex;

use crate::bili::wbi::{
    DEFAULT_WBI_TTL, WbiKeys, encode_uri_component, sign_params, to_lower_hex, to_upper_hex,
};
use crate::error::{BiliError, Result};

type HmacSha256 = Hmac<Sha256>;

pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:153.0) Gecko/20100101 Firefox/153.0";
pub const API_BASE: &str = "https://api.bilibili.com";
pub const WEB_BASE: &str = "https://www.bilibili.com";
pub const SEARCH_BASE: &str = "https://search.bilibili.com";
pub const PASSPORT_BASE: &str = "https://passport.bilibili.com";

const JSON_ACCEPT: &str = "application/json, text/plain, */*";
const ACCEPT_LANG: &str = "zh-CN,zh;q=0.9,en;q=0.8";
const WEB_TICKET_HMAC_KEY: &str = "XgwSnGZ1p";
const DEFAULT_TICKET_TTL_SECS: u64 = 259_200;
const ONE_YEAR_SECS: u64 = 365 * 24 * 60 * 60;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_MAX_ATTEMPTS: usize = 2;
const RETRY_BASE_DELAY: Duration = Duration::from_millis(300);

const SESSION_COOKIE_KEYS: &[&str] = &[
    "SESSDATA",
    "bili_jct",
    "DedeUserID",
    "DedeUserID__ckMd5",
    "sid",
    "buvid_fp",
    "x-bili-gaia-vtoken",
];

const SENSITIVE_REDACT_KEYS: &[&str] = &[
    "sessdata",
    "bili_jct",
    "buvid3",
    "buvid4",
    "bili_ticket",
    "refresh_token",
    "dedeuserid",
];

/// Redact sensitive Bilibili cookie/token values in both `key=value` (cookie/query)
/// and JSON `"key":"value"` / `"key": "value"` formats, replacing values with `<redacted>`.
pub fn redact_sensitive(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        // JSON format: "key":"value" or "key": "value"
        if bytes[i] == b'"' {
            if let Some(key_len) = match_sensitive_key_at(bytes, i + 1, b'"') {
                let mut j = i + 1 + key_len + 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'"' {
                        out.push_str(&input[i..=j]);
                        let mut k = j + 1;
                        while k < bytes.len() {
                            if bytes[k] == b'\\' && k + 1 < bytes.len() {
                                k += 2;
                            } else if bytes[k] == b'"' {
                                break;
                            } else {
                                k += 1;
                            }
                        }
                        out.push_str("<redacted>");
                        if k < bytes.len() && bytes[k] == b'"' {
                            out.push('"');
                            i = k + 1;
                        } else {
                            i = k;
                        }
                        continue;
                    }
                }
            }
        }

        // Cookie / query format: key=value (up to ';', '&', whitespace, quotes, or end)
        let left_boundary =
            i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if left_boundary {
            if let Some(key_len) = match_sensitive_key_at(bytes, i, b'=') {
                out.push_str(&input[i..i + key_len + 1]);
                let mut k = i + key_len + 1;
                while k < bytes.len()
                    && !matches!(bytes[k], b';' | b'&' | b'"' | b'\'')
                    && !bytes[k].is_ascii_whitespace()
                {
                    k += 1;
                }
                out.push_str("<redacted>");
                i = k;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn match_sensitive_key_at(bytes: &[u8], start: usize, expected_after: u8) -> Option<usize> {
    for &key in SENSITIVE_REDACT_KEYS {
        let len = key.len();
        if start + len < bytes.len()
            && bytes[start..start + len].eq_ignore_ascii_case(key.as_bytes())
            && bytes[start + len] == expected_after
        {
            return Some(len);
        }
    }
    None
}

/// Request headers suitable for media CDN playback and cover fetches.
#[derive(Clone, PartialEq, Eq)]
pub struct BiliHeaders {
    pub user_agent: String,
    pub referer: String,
    pub accept_language: String,
    pub cookie: Option<String>,
}

impl BiliHeaders {
    pub fn to_pairs(&self) -> Vec<(&'static str, &str)> {
        let mut pairs = vec![
            ("User-Agent", self.user_agent.as_str()),
            ("Referer", self.referer.as_str()),
            ("Accept-Language", self.accept_language.as_str()),
        ];
        if let Some(cookie) = self.cookie.as_deref() {
            if !cookie.is_empty() {
                pairs.push(("Cookie", cookie));
            }
        }
        pairs
    }
}

impl fmt::Debug for BiliHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BiliHeaders")
            .field("user_agent", &self.user_agent)
            .field("referer", &self.referer)
            .field("accept_language", &self.accept_language)
            .field("cookie", &self.cookie.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Unified HTTP client for Bilibili APIs with RFC 6265 cookie jar, device bootstrap,
/// WBI request signing, and anti-risk recovery.
pub struct BiliClient {
    http: reqwest::Client,
    jar: RwLock<CookieJar>,
    wbi_keys: RwLock<Option<WbiKeys>>,
    wbi_refresh_lock: Mutex<()>,
    bootstrap_lock: Mutex<()>,
    buvid_activated: AtomicBool,
    lazy_bootstrap: bool,
    api_base: String,
    web_base: String,
    passport_base: String,
    cookie_domain: String,
    cookie_secure: bool,
    max_attempts: usize,
    retry_base_delay: Duration,
}

impl fmt::Debug for BiliClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let jar = self.jar.read().unwrap_or_else(|e| e.into_inner());
        let has_wbi = self.wbi_keys.read().unwrap_or_else(|e| e.into_inner()).is_some();
        f.debug_struct("BiliClient")
            .field("api_base", &self.api_base)
            .field("web_base", &self.web_base)
            .field("passport_base", &self.passport_base)
            .field("jar", &*jar)
            .field("has_wbi_keys", &has_wbi)
            .field("max_attempts", &self.max_attempts)
            .finish()
    }
}

impl BiliClient {
    pub fn new() -> Result<Self> {
        Self::build(
            API_BASE.to_string(),
            WEB_BASE.to_string(),
            PASSPORT_BASE.to_string(),
            "bilibili.com".to_string(),
            true,
            false,
            true,
            DEFAULT_MAX_ATTEMPTS,
            RETRY_BASE_DELAY,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        api_base: String,
        web_base: String,
        passport_base: String,
        cookie_domain: String,
        cookie_secure: bool,
        no_proxy: bool,
        lazy_bootstrap: bool,
        max_attempts: usize,
        retry_base_delay: Duration,
    ) -> Result<Self> {
        let mut builder = reqwest::Client::builder().timeout(DEFAULT_TIMEOUT);
        if no_proxy {
            builder = builder.no_proxy();
        }
        let http = builder.build().map_err(|err| {
            BiliError::Network(format!("failed to build HTTP client: {}", err.without_url()))
        })?;
        Ok(Self {
            http,
            jar: RwLock::new(CookieJar::default()),
            wbi_keys: RwLock::new(None),
            wbi_refresh_lock: Mutex::new(()),
            bootstrap_lock: Mutex::new(()),
            buvid_activated: AtomicBool::new(false),
            lazy_bootstrap,
            api_base: api_base.trim_end_matches('/').to_string(),
            web_base: web_base.trim_end_matches('/').to_string(),
            passport_base: passport_base.trim_end_matches('/').to_string(),
            cookie_domain,
            cookie_secure,
            max_attempts: max_attempts.max(1),
            retry_base_delay,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_endpoints(api_base: String, web_base: String) -> Result<Self> {
        let passport_base = api_base.clone();
        Self::with_test_passport_endpoint(api_base, web_base, passport_base)
    }

    #[cfg(test)]
    pub(crate) fn with_test_endpoints_lazy(api_base: String, web_base: String) -> Result<Self> {
        Self::build(
            api_base.clone(),
            web_base,
            api_base,
            "127.0.0.1".to_string(),
            false,
            true,
            true,
            2,
            Duration::from_millis(5),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_test_passport_endpoint(
        api_base: String,
        web_base: String,
        passport_base: String,
    ) -> Result<Self> {
        Self::build(
            api_base,
            web_base,
            passport_base,
            "127.0.0.1".to_string(),
            false,
            true,
            false,
            2,
            Duration::from_millis(5),
        )
    }

    /// Prepare local device identity cookies (`_uuid`, `b_lsid`, `b_nut`), fetch
    /// `buvid3`/`buvid4` from `/x/frontend/finger/spi`, obtain `bili_ticket` (plus
    /// WBI keys) from `GenWebTicket`, and perform best-effort buvid activation.
    pub async fn bootstrap_device(&self) -> Result<()> {
        let _guard = self.bootstrap_lock.lock().await;
        self.bootstrap_device_locked().await
    }

    async fn bootstrap_device_locked(&self) -> Result<()> {
        self.ensure_local_identity()?;

        if !self.has_device_identity() {
            self.fetch_buvids().await?;
        }

        if !self.has_valid_ticket(unix_seconds()) {
            self.fetch_ticket().await?;
        }

        if !self.buvid_activated.load(Ordering::Acquire) && self.activate_buvid().await {
            self.buvid_activated.store(true, Ordering::Release);
        }
        Ok(())
    }

    async fn ensure_bootstrapped(&self) {
        if !self.lazy_bootstrap || self.is_bootstrapped(unix_seconds()) {
            return;
        }
        let _guard = self.bootstrap_lock.lock().await;
        if self.is_bootstrapped(unix_seconds()) {
            return;
        }
        let _ = self.bootstrap_device_locked().await;
    }

    fn is_bootstrapped(&self, now_secs: u64) -> bool {
        let jar = self.jar.read().unwrap_or_else(|e| e.into_inner());
        jar.contains("_uuid", now_secs)
            && jar.contains("b_lsid", now_secs)
            && jar.contains("b_nut", now_secs)
            && jar.contains("buvid3", now_secs)
            && jar.contains("buvid4", now_secs)
            && jar.contains("bili_ticket", now_secs)
            && jar
                .value("bili_ticket_expires", now_secs)
                .and_then(|v| v.parse::<u64>().ok())
                .is_some_and(|expires| now_secs < expires)
    }

    /// Perform a GET request and return the validated JSON envelope (`code == 0`,
    /// rejecting `v_voucher`-only gaia risk-control responses).
    pub async fn get_json(
        &self,
        path: &str,
        query: &[(&str, &str)],
        signed: bool,
    ) -> Result<Value> {
        self.send_json(Method::GET, path, query, None, signed).await
    }

    /// Perform a form-encoded POST request, automatically appending `csrf` from
    /// the `bili_jct` cookie and including `Origin`.
    pub async fn post_form(&self, path: &str, form: &[(&str, &str)]) -> Result<Value> {
        let body = self.encode_form_body(form, true);
        self.send_json(Method::POST, path, &[], Some(body), false)
            .await
    }

    /// Perform a GET request against `www.bilibili.com` and return the response body as text.
    pub async fn web_get_text(&self, path: &str) -> Result<String> {
        self.ensure_bootstrapped().await;
        let url = self.build_url(&self.web_base, path, None)?;
        let response = match self
            .send_with_transport_retry(&Method::GET, &url, None)
            .await
        {
            Ok(resp) => resp,
            Err(HttpAttemptError::PreconditionFailed) => {
                return Err(BiliError::RiskControl("HTTP 412: request blocked".into()));
            }
            Err(HttpAttemptError::Other(err)) => return Err(err),
        };
        self.ingest_response_cookies(&url, response.headers());
        let bytes = response.bytes().await.map_err(|err| {
            BiliError::Network(format!("failed to read response body: {}", err.without_url()))
        })?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Perform a GET request against `passport.bilibili.com` and return the validated
    /// JSON envelope (`code == 0`).
    pub async fn passport_get_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.send_json_at(&self.passport_base, Method::GET, path, query, None, false)
            .await
    }

    /// Perform a form-encoded POST request against `passport.bilibili.com`, optionally
    /// suppressing automatic `csrf` injection (e.g. `/login/exit/v2` expects `biliCSRF`).
    pub async fn passport_post_form_raw(
        &self,
        path: &str,
        form: &[(&str, &str)],
        include_csrf: bool,
    ) -> Result<Value> {
        let body = self.encode_form_body(form, include_csrf);
        self.send_json_at(
            &self.passport_base,
            Method::POST,
            path,
            &[],
            Some(body),
            false,
        )
        .await
    }

    /// Read an unexpired cookie value from the client jar.
    pub fn cookie_value(&self, name: &str) -> Option<String> {
        self.jar
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .value(name, unix_seconds())
    }

    fn encode_form_body(&self, form: &[(&str, &str)], include_csrf: bool) -> String {
        let mut fields: Vec<(&str, String)> = Vec::with_capacity(form.len() + usize::from(include_csrf));
        for &(key, value) in form {
            if !include_csrf || key != "csrf" {
                fields.push((key, value.to_string()));
            }
        }
        if include_csrf {
            let csrf = self
                .jar
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .csrf(unix_seconds())
                .unwrap_or_default();
            fields.push(("csrf", csrf));
        }

        fields
            .iter()
            .map(|(k, v)| format!("{}={}", encode_uri_component(k), encode_uri_component(v)))
            .collect::<Vec<_>>()
            .join("&")
    }

    /// Set authenticated session cookies (e.g. from QR login or keyring restore).
    pub fn set_session_cookies<I, K, V>(&self, cookies: I)
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let now = unix_seconds();
        let mut jar = self.jar.write().unwrap_or_else(|e| e.into_inner());
        for (name, value) in cookies {
            let name = name.into();
            let value = value.into();
            if name.is_empty() || value.is_empty() {
                continue;
            }
            jar.set_replace(BiliCookie {
                name,
                value,
                domain: self.cookie_domain.clone(),
                path: "/".to_string(),
                expires_at: Some(now + ONE_YEAR_SECS),
                secure: self.cookie_secure,
                http_only: false,
                host_only: false,
            });
        }
    }

    /// Clear session cookies while preserving device identity cookies (`buvid3`, `buvid4`,
    /// `_uuid`, `b_lsid`, `b_nut`, `bili_ticket`).
    pub fn clear_session_cookies(&self) {
        let mut jar = self.jar.write().unwrap_or_else(|e| e.into_inner());
        jar.clear_session();
    }

    /// Headers for media CDN requests (includes full cookie set for origin-fallback auth).
    pub fn stream_headers(&self) -> BiliHeaders {
        let cookie = self
            .jar
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .all_cookie_header(unix_seconds());
        BiliHeaders {
            user_agent: USER_AGENT.to_string(),
            referer: format!("{}/", self.web_base),
            accept_language: ACCEPT_LANG.to_string(),
            cookie,
        }
    }

    /// Validate a Bilibili JSON envelope and extract its `data` field.
    pub fn extract_data(mut payload: Value) -> Result<Value> {
        check_envelope(&payload)?;
        Ok(payload
            .get_mut("data")
            .map(Value::take)
            .unwrap_or(Value::Null))
    }

    fn ensure_local_identity(&self) -> Result<()> {
        let now_ms = unix_millis();
        let now_secs = (now_ms / 1000) as u64;
        let expires = Some(now_secs + ONE_YEAR_SECS);

        let needs_uuid;
        let needs_lsid;
        let needs_nut;
        {
            let jar = self.jar.read().unwrap_or_else(|e| e.into_inner());
            needs_uuid = !jar.contains("_uuid", now_secs);
            needs_lsid = !jar.contains("b_lsid", now_secs);
            needs_nut = !jar.contains("b_nut", now_secs);
        }

        let uuid = if needs_uuid {
            Some(generate_uuid()?)
        } else {
            None
        };
        let lsid = if needs_lsid {
            Some(generate_b_lsid(now_ms)?)
        } else {
            None
        };

        let mut jar = self.jar.write().unwrap_or_else(|e| e.into_inner());
        if let Some(value) = uuid {
            jar.set_replace(self.local_cookie("_uuid", value, expires));
        }
        if let Some(value) = lsid {
            jar.set_replace(self.local_cookie("b_lsid", value, expires));
        }
        if needs_nut {
            jar.set_replace(self.local_cookie("b_nut", now_secs.to_string(), expires));
        }
        Ok(())
    }

    fn local_cookie(&self, name: &str, value: String, expires_at: Option<u64>) -> BiliCookie {
        BiliCookie {
            name: name.to_string(),
            value,
            domain: self.cookie_domain.clone(),
            path: "/".to_string(),
            expires_at,
            secure: self.cookie_secure,
            http_only: false,
            host_only: false,
        }
    }

    fn has_device_identity(&self) -> bool {
        let now = unix_seconds();
        let jar = self.jar.read().unwrap_or_else(|e| e.into_inner());
        jar.contains("buvid3", now) && jar.contains("buvid4", now)
    }

    fn has_valid_ticket(&self, now_secs: u64) -> bool {
        let jar = self.jar.read().unwrap_or_else(|e| e.into_inner());
        if !jar.contains("bili_ticket", now_secs) {
            return false;
        }
        jar.value("bili_ticket_expires", now_secs)
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|expires| now_secs < expires)
    }

    async fn fetch_buvids(&self) -> Result<()> {
        let url = self.build_url(&self.api_base, "/x/frontend/finger/spi", None)?;
        let response = self
            .send_once(Method::GET, &url, None, BOOTSTRAP_TIMEOUT)
            .await?;
        let status = response.status();
        self.ingest_response_cookies(&url, response.headers());
        let bytes = response
            .bytes()
            .await
            .map_err(|err| BiliError::Network(format!("finger/spi read failed: {}", err.without_url())))?;

        if status != StatusCode::OK {
            return Err(BiliError::Network(format!(
                "finger/spi HTTP {}: {}",
                status.as_u16(),
                body_snippet(&bytes)
            )));
        }

        let json: Value = serde_json::from_slice(&bytes)
            .map_err(|err| BiliError::Upstream(format!("finger/spi invalid JSON: {err}")))?;
        let data = Self::extract_data(json)?;
        let buvid3 = data
            .get("b_3")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BiliError::Upstream("finger/spi missing b_3".into()))?;
        let buvid4 = data
            .get("b_4")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BiliError::Upstream("finger/spi missing b_4".into()))?;

        let expires = Some(unix_seconds() + ONE_YEAR_SECS);
        let mut jar = self.jar.write().unwrap_or_else(|e| e.into_inner());
        jar.set_replace(self.local_cookie("buvid3", buvid3.to_string(), expires));
        jar.set_replace(self.local_cookie("buvid4", buvid4.to_string(), expires));
        Ok(())
    }

    async fn fetch_ticket(&self) -> Result<()> {
        let ts = unix_seconds();
        let csrf = self
            .jar
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .csrf(ts)
            .unwrap_or_default();
        let hexsign = ticket_hex_sign(ts);
        let query = format!(
            "key_id=ec02&hexsign={hexsign}&context%5Bts%5D={ts}&csrf={}",
            encode_uri_component(&csrf)
        );
        let url = self.build_url(
            &self.api_base,
            "/bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket",
            Some(&query),
        )?;

        let response = self
            .send_once(Method::POST, &url, None, BOOTSTRAP_TIMEOUT)
            .await?;
        let status = response.status();
        self.ingest_response_cookies(&url, response.headers());
        let bytes = response
            .bytes()
            .await
            .map_err(|err| BiliError::Network(format!("GenWebTicket read failed: {}", err.without_url())))?;

        if status != StatusCode::OK {
            return Err(BiliError::Network(format!(
                "GenWebTicket HTTP {}: {}",
                status.as_u16(),
                body_snippet(&bytes)
            )));
        }

        let json: Value = serde_json::from_slice(&bytes)
            .map_err(|err| BiliError::Upstream(format!("GenWebTicket invalid JSON: {err}")))?;
        let data = Self::extract_data(json)?;
        let ticket = data
            .get("ticket")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BiliError::Upstream("GenWebTicket missing ticket".into()))?;
        let created_at = data
            .get("created_at")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .unwrap_or(ts);
        let ttl = data
            .get("ttl")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TICKET_TTL_SECS);
        let expires = Some(unix_seconds() + ttl);

        {
            let mut jar = self.jar.write().unwrap_or_else(|e| e.into_inner());
            jar.set_replace(self.local_cookie("bili_ticket", ticket.to_string(), expires));
            jar.set_replace(self.local_cookie(
                "bili_ticket_expires",
                created_at.saturating_add(ttl).to_string(),
                expires,
            ));
        }

        if let (Some(img), Some(sub)) = (
            data.pointer("/nav/img").and_then(Value::as_str),
            data.pointer("/nav/sub").and_then(Value::as_str),
        ) {
            if let Ok(keys) = WbiKeys::from_urls(img, sub) {
                *self.wbi_keys.write().unwrap_or_else(|e| e.into_inner()) = Some(keys);
            }
        }

        Ok(())
    }

    async fn activate_buvid(&self) -> bool {
        let Ok(url) = Url::parse(&format!("{}/", self.web_base)) else {
            return false;
        };
        if let Ok(response) = self
            .send_once(Method::GET, &url, None, BOOTSTRAP_TIMEOUT)
            .await
        {
            self.ingest_response_cookies(&url, response.headers());
            return true;
        }
        false
    }

    fn invalidate_wbi_keys(&self) {
        *self.wbi_keys.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    async fn get_wbi_keys(&self, force: bool) -> Result<WbiKeys> {
        if !force {
            if let Some(keys) = self
                .wbi_keys
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                if keys.is_fresh(DEFAULT_WBI_TTL) {
                    return Ok(keys.clone());
                }
            }
        }

        let _guard = self.wbi_refresh_lock.lock().await;
        if !force {
            if let Some(keys) = self
                .wbi_keys
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                if keys.is_fresh(DEFAULT_WBI_TTL) {
                    return Ok(keys.clone());
                }
            }
        }

        let url = self.build_url(&self.api_base, "/x/web-interface/nav", None)?;
        let response = self
            .send_once(Method::GET, &url, None, DEFAULT_TIMEOUT)
            .await?;
        let status = response.status();
        self.ingest_response_cookies(&url, response.headers());
        let bytes = response
            .bytes()
            .await
            .map_err(|err| BiliError::Network(format!("nav read failed: {}", err.without_url())))?;

        if status != StatusCode::OK {
            return Err(BiliError::Network(format!(
                "nav HTTP {}: {}",
                status.as_u16(),
                body_snippet(&bytes)
            )));
        }

        let json: Value = serde_json::from_slice(&bytes)
            .map_err(|err| BiliError::Upstream(format!("nav invalid JSON: {err}")))?;
        // `/x/web-interface/nav` returns code -101 when logged out, yet still includes `wbi_img`.
        let img_url = json
            .pointer("/data/wbi_img/img_url")
            .and_then(Value::as_str)
            .ok_or_else(|| BiliError::Upstream("nav missing wbi_img.img_url".into()))?;
        let sub_url = json
            .pointer("/data/wbi_img/sub_url")
            .and_then(Value::as_str)
            .ok_or_else(|| BiliError::Upstream("nav missing wbi_img.sub_url".into()))?;

        let keys = WbiKeys::from_urls(img_url, sub_url)?;
        *self.wbi_keys.write().unwrap_or_else(|e| e.into_inner()) = Some(keys.clone());
        Ok(keys)
    }

    async fn send_json(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        form_body: Option<String>,
        signed: bool,
    ) -> Result<Value> {
        self.send_json_at(&self.api_base, method, path, query, form_body, signed)
            .await
    }

    async fn send_json_at(
        &self,
        base: &str,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        form_body: Option<String>,
        signed: bool,
    ) -> Result<Value> {
        self.ensure_bootstrapped().await;
        let mut use_signature = signed;
        let mut signature_retried = false;

        loop {
            let query_string = if use_signature {
                let keys = self.get_wbi_keys(signature_retried).await?;
                Some(sign_params(query, &keys.mixin_key, unix_seconds()))
            } else if query.is_empty() {
                None
            } else {
                Some(encode_plain_query(query))
            };

            let url = self.build_url(base, path, query_string.as_deref())?;
            let response = match self
                .send_with_transport_retry(&method, &url, form_body.as_deref())
                .await
            {
                Ok(resp) => resp,
                Err(HttpAttemptError::PreconditionFailed) => {
                    if !signature_retried {
                        signature_retried = true;
                        use_signature = true;
                        self.invalidate_wbi_keys();
                        continue;
                    }
                    return Err(BiliError::RiskControl("HTTP 412: request blocked".into()));
                }
                Err(HttpAttemptError::Other(err)) => return Err(err),
            };

            self.ingest_response_cookies(&url, response.headers());
            let bytes = response.bytes().await.map_err(|err| {
                BiliError::Network(format!("failed to read response body: {}", err.without_url()))
            })?;
            let json: Value = serde_json::from_slice(&bytes)
                .map_err(|err| BiliError::Upstream(format!("invalid JSON response: {err}")))?;

            if is_retryable_risk_envelope(&json) && !signature_retried {
                signature_retried = true;
                use_signature = true;
                self.invalidate_wbi_keys();
                continue;
            }

            check_envelope(&json)?;
            return Ok(json);
        }
    }

    async fn send_with_transport_retry(
        &self,
        method: &Method,
        url: &Url,
        form_body: Option<&str>,
    ) -> std::result::Result<Response, HttpAttemptError> {
        let mut attempt = 1usize;

        loop {
            match self
                .send_once(method.clone(), url, form_body, DEFAULT_TIMEOUT)
                .await
            {
                Ok(response) => {
                    let status = response.status();
                    if status == StatusCode::OK {
                        return Ok(response);
                    }
                    if status == StatusCode::PRECONDITION_FAILED {
                        return Err(HttpAttemptError::PreconditionFailed);
                    }
                    let retryable = status == StatusCode::REQUEST_TIMEOUT
                        || status == StatusCode::TOO_MANY_REQUESTS
                        || status.is_server_error();
                    let body = response.bytes().await.unwrap_or_default();
                    if retryable && attempt < self.max_attempts {
                        tokio::time::sleep(backoff_delay(self.retry_base_delay, attempt)).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(HttpAttemptError::Other(BiliError::Network(format!(
                        "HTTP {}: {}",
                        status.as_u16(),
                        body_snippet(&body)
                    ))));
                }
                Err(err) => {
                    if attempt < self.max_attempts {
                        tokio::time::sleep(backoff_delay(self.retry_base_delay, attempt)).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(HttpAttemptError::Other(err));
                }
            }
        }
    }

    async fn send_once(
        &self,
        method: Method,
        url: &Url,
        form_body: Option<&str>,
        timeout: Duration,
    ) -> Result<Response> {
        let is_post = method == Method::POST;
        let headers = self.build_request_headers(url, is_post);
        let mut req = self.http.request(method, url.clone()).headers(headers).timeout(timeout);
        if let Some(body) = form_body {
            req = req.body(body.to_string());
        }
        req.send()
            .await
            .map_err(|err| BiliError::Network(format!("HTTP request failed: {}", err.without_url())))
    }

    fn build_request_headers(&self, url: &Url, is_post: bool) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(HDR_USER_AGENT, HeaderValue::from_static(USER_AGENT));
        headers.insert(ACCEPT, HeaderValue::from_static(JSON_ACCEPT));
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(ACCEPT_LANG));

        let referer = format!("{}/", self.referer_for(url));
        if let Ok(value) = HeaderValue::from_str(&referer) {
            headers.insert(REFERER, value);
        }

        if is_post {
            if let Ok(origin) = HeaderValue::from_str(&self.web_base) {
                headers.insert(ORIGIN, origin);
            }
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded"),
            );
        }

        let cookie = self
            .jar
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .cookie_header_for(url, unix_seconds());
        if let Some(cookie) = cookie {
            if let Ok(value) = HeaderValue::from_str(&cookie) {
                headers.insert(COOKIE, value);
            }
        }

        headers
    }

    fn referer_for(&self, url: &Url) -> &str {
        match url.host_str() {
            Some("api.bilibili.com") | Some("passport.bilibili.com") => &self.web_base,
            Some("search.bilibili.com") => SEARCH_BASE,
            _ => &self.web_base,
        }
    }

    fn build_url(&self, base: &str, path: &str, query: Option<&str>) -> Result<Url> {
        let normalized = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        let raw = match query {
            Some(q) if !q.is_empty() => format!("{base}{normalized}?{q}"),
            _ => format!("{base}{normalized}"),
        };
        Url::parse(&raw)
            .map_err(|err| BiliError::InvalidArgument(format!("invalid request URL: {err}")))
    }

    fn ingest_response_cookies(&self, url: &Url, headers: &HeaderMap) {
        let now = unix_seconds();
        let mut jar = self.jar.write().unwrap_or_else(|e| e.into_inner());
        jar.ingest(url, headers, now);
    }
}

enum HttpAttemptError {
    PreconditionFailed,
    Other(BiliError),
}

fn check_envelope(payload: &Value) -> Result<()> {
    let obj = payload
        .as_object()
        .ok_or_else(|| BiliError::Upstream("response root is not a JSON object".into()))?;
    let code = obj.get("code").and_then(Value::as_i64);

    if code == Some(0) {
        if is_voucher_only(obj) {
            return Err(BiliError::RiskControl(
                "code -352: risk control challenge (v_voucher)".into(),
            ));
        }
        return Ok(());
    }

    let code_num = code.unwrap_or(-1);
    let message = obj
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    match code_num {
        -352 | -412 | -799 => Err(BiliError::RiskControl(format!("code {code_num}: {message}"))),
        -101 => Err(BiliError::NotAuthenticated(format!(
            "code {code_num}: {message}"
        ))),
        -404 | 62002 | 62004 => Err(BiliError::NotFound(format!("code {code_num}: {message}"))),
        _ => Err(BiliError::Upstream(format!("code {code_num}: {message}"))),
    }
}

fn is_voucher_only(obj: &serde_json::Map<String, Value>) -> bool {
    let Some(data) = obj.get("data").and_then(Value::as_object) else {
        return false;
    };
    let has_voucher = data
        .get("v_voucher")
        .and_then(Value::as_str)
        .is_some_and(|v| !v.is_empty());
    has_voucher && data.len() <= 1
}

fn is_retryable_risk_envelope(payload: &Value) -> bool {
    let Some(obj) = payload.as_object() else {
        return false;
    };
    match obj.get("code").and_then(Value::as_i64) {
        Some(0) => is_voucher_only(obj),
        Some(-352 | -412) => true,
        _ => false,
    }
}

fn encode_plain_query(query: &[(&str, &str)]) -> String {
    query
        .iter()
        .map(|(k, v)| format!("{}={}", encode_uri_component(k), encode_uri_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn body_snippet(bytes: &[u8]) -> String {
    let text = redact_sensitive(&String::from_utf8_lossy(bytes));
    if text.chars().count() > 200 {
        let prefix: String = text.chars().take(200).collect();
        format!("{prefix}...")
    } else {
        text
    }
}

fn backoff_delay(base: Duration, attempt: usize) -> Duration {
    let shift = attempt.saturating_sub(1).min(6) as u32;
    let base_ms = base.as_millis().saturating_mul(1u128 << shift) as f64;
    let jitter_ratio = random_unit_f64() * 0.6 - 0.3; // ±30%
    let millis = (base_ms * (1.0 + jitter_ratio)).clamp(0.0, 30_000.0) as u64;
    Duration::from_millis(millis)
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::getrandom(&mut buf)
        .map_err(|err| BiliError::Internal(format!("CSPRNG failed: {err}")))?;
    Ok(buf)
}

fn random_unit_f64() -> f64 {
    let mut buf = [0u8; 4];
    if getrandom::getrandom(&mut buf).is_err() {
        return 0.5;
    }
    u32::from_le_bytes(buf) as f64 / u32::MAX as f64
}

fn generate_uuid() -> Result<String> {
    let mut b = random_bytes::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40; // UUID v4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant
    let suffix_bytes = random_bytes::<4>()?;
    let suffix = 10_000 + (u32::from_le_bytes(suffix_bytes) % 90_000);
    Ok(format!(
        "{}-{}-{}-{}-{}{}infoc",
        to_upper_hex(&b[0..4]),
        to_upper_hex(&b[4..6]),
        to_upper_hex(&b[6..8]),
        to_upper_hex(&b[8..10]),
        to_upper_hex(&b[10..16]),
        suffix
    ))
}

fn generate_b_lsid(now_ms: u128) -> Result<String> {
    let head = (now_ms & 0xffff_ffff) as u32;
    let rand = random_bytes::<4>()?;
    Ok(format!("{head:08X}{}", to_upper_hex(&rand)))
}

fn ticket_hex_sign(ts: u64) -> String {
    let mut mac =
        HmacSha256::new_from_slice(WEB_TICKET_HMAC_KEY.as_bytes()).expect("HMAC accepts any key");
    mac.update(format!("ts{ts}").as_bytes());
    to_lower_hex(&mac.finalize().into_bytes())
}

#[derive(Clone)]
struct BiliCookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    expires_at: Option<u64>,
    secure: bool,
    http_only: bool,
    host_only: bool,
}

impl fmt::Debug for BiliCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BiliCookie")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("domain", &self.domain)
            .field("path", &self.path)
            .field("expires_at", &self.expires_at)
            .field("secure", &self.secure)
            .field("http_only", &self.http_only)
            .field("host_only", &self.host_only)
            .finish()
    }
}

impl BiliCookie {
    fn is_expired_at(&self, now_secs: u64) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now_secs)
    }

    fn domain_matches(&self, host: &str) -> bool {
        let h = host.to_ascii_lowercase();
        if h == self.domain {
            return true;
        }
        if self.host_only || looks_like_ip(&h) {
            return false;
        }
        h.ends_with(&format!(".{}", self.domain))
    }

    fn path_matches(&self, request_path: &str) -> bool {
        if request_path == self.path {
            return true;
        }
        if !request_path.starts_with(&self.path) {
            return false;
        }
        if self.path.ends_with('/') {
            return true;
        }
        request_path.as_bytes().get(self.path.len()) == Some(&b'/')
    }

    fn storage_key(&self) -> String {
        format!("{}|{}|{}", self.domain.to_ascii_lowercase(), self.path, self.name)
    }
}

#[derive(Default)]
struct CookieJar {
    cookies: HashMap<String, BiliCookie>,
}

impl fmt::Debug for CookieJar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<&str> = self.cookies.values().map(|c| c.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        f.debug_struct("CookieJar")
            .field("count", &self.cookies.len())
            .field("names", &names)
            .finish()
    }
}

impl CookieJar {
    fn set_replace(&mut self, cookie: BiliCookie) {
        self.cookies.retain(|_, existing| existing.name != cookie.name);
        self.cookies.insert(cookie.storage_key(), cookie);
    }

    fn value(&self, name: &str, now_secs: u64) -> Option<String> {
        self.cookies
            .values()
            .filter(|c| c.name == name && !c.is_expired_at(now_secs))
            .max_by_key(|c| c.path.len())
            .map(|c| c.value.clone())
    }

    fn contains(&self, name: &str, now_secs: u64) -> bool {
        self.value(name, now_secs).is_some()
    }

    fn csrf(&self, now_secs: u64) -> Option<String> {
        self.value("bili_jct", now_secs)
    }

    fn clear_session(&mut self) {
        self.cookies
            .retain(|_, cookie| !SESSION_COOKIE_KEYS.contains(&cookie.name.as_str()));
    }

    fn cookie_header_for(&self, url: &Url, now_secs: u64) -> Option<String> {
        let host = url.host_str()?;
        let path = if url.path().is_empty() {
            "/"
        } else {
            url.path()
        };
        let is_https = url.scheme() == "https";

        let mut matched: Vec<&BiliCookie> = self
            .cookies
            .values()
            .filter(|c| {
                !c.is_expired_at(now_secs)
                    && c.domain_matches(host)
                    && c.path_matches(path)
                    && (!c.secure || is_https)
            })
            .collect();
        if matched.is_empty() {
            return None;
        }
        matched.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then_with(|| a.name.cmp(&b.name)));
        Some(
            matched
                .into_iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    fn all_cookie_header(&self, now_secs: u64) -> Option<String> {
        let mut selected: HashMap<&str, &BiliCookie> = HashMap::new();
        for cookie in self.cookies.values() {
            if cookie.is_expired_at(now_secs) {
                continue;
            }
            let replace = selected
                .get(cookie.name.as_str())
                .is_none_or(|existing| cookie.path.len() > existing.path.len());
            if replace {
                selected.insert(cookie.name.as_str(), cookie);
            }
        }
        if selected.is_empty() {
            return None;
        }
        let mut matched: Vec<&BiliCookie> = selected.into_values().collect();
        matched.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then_with(|| a.name.cmp(&b.name)));
        Some(
            matched
                .into_iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    fn ingest(&mut self, url: &Url, headers: &HeaderMap, now_secs: u64) {
        let Some(host) = url.host_str() else {
            return;
        };
        for raw_val in headers.get_all(SET_COOKIE) {
            let Ok(raw_str) = raw_val.to_str() else {
                continue;
            };
            for single in split_merged_set_cookie(raw_str) {
                if let Some(cookie) = parse_set_cookie(single, host, now_secs) {
                    let key = cookie.storage_key();
                    if cookie.is_expired_at(now_secs) {
                        self.cookies.remove(&key);
                    } else {
                        self.cookies.insert(key, cookie);
                    }
                }
            }
        }
    }
}

fn split_merged_set_cookie(merged: &str) -> Vec<&str> {
    if !merged.contains(',') {
        return vec![merged];
    }
    let bytes = merged.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b',' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let tok_start = j;
            while j < bytes.len() && is_cookie_token_char(bytes[j]) {
                j += 1;
            }
            if j > tok_start && j < bytes.len() && bytes[j] == b'=' {
                let piece = merged[start..i].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                start = i + 1;
            }
        }
        i += 1;
    }
    let tail = merged[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    if parts.is_empty() {
        vec![merged]
    } else {
        parts
    }
}

fn is_cookie_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

fn parse_set_cookie(header: &str, request_host: &str, now_secs: u64) -> Option<BiliCookie> {
    let mut segments = header.split(';');
    let first = segments.next()?;
    let (name, value) = first.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let value = value.trim();

    let mut domain_attr: Option<String> = None;
    let mut path = String::new();
    let mut expires_at: Option<u64> = None;
    let mut max_age: Option<i64> = None;
    let mut secure = false;
    let mut http_only = false;

    for segment in segments {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (key, attr_value) = match trimmed.split_once('=') {
            Some((k, v)) => (k.trim().to_ascii_lowercase(), v.trim()),
            None => (trimmed.to_ascii_lowercase(), ""),
        };
        match key.as_str() {
            "domain" => domain_attr = Some(attr_value.to_string()),
            "path" => path = attr_value.to_string(),
            "expires" => expires_at = parse_http_date(attr_value),
            "max-age" => max_age = attr_value.parse::<i64>().ok(),
            "secure" => secure = true,
            "httponly" => http_only = true,
            _ => {}
        }
    }

    let host = request_host.to_ascii_lowercase();
    let host_only = domain_attr.as_deref().is_none_or(str::is_empty);
    let mut domain = if host_only {
        host.clone()
    } else {
        domain_attr.unwrap_or_default().to_ascii_lowercase()
    };
    if let Some(stripped) = domain.strip_prefix('.') {
        domain = stripped.to_string();
    }

    if !host_only {
        let matches = host == domain || (host.ends_with(&format!(".{domain}")) && !looks_like_ip(&host));
        if !matches {
            return None;
        }
    }

    if path.is_empty() || !path.starts_with('/') {
        path = "/".to_string();
    }

    if let Some(age) = max_age {
        expires_at = Some(if age <= 0 {
            0
        } else {
            now_secs.saturating_add(age as u64)
        });
    }

    Some(BiliCookie {
        name: name.to_string(),
        value: value.to_string(),
        domain,
        path,
        expires_at,
        secure,
        http_only,
        host_only,
    })
}

fn looks_like_ip(host: &str) -> bool {
    host.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

/// Parse RFC 1123, RFC 850, and asctime HTTP dates into UTC Unix seconds.
fn parse_http_date(raw: &str) -> Option<u64> {
    let tokens: Vec<&str> = raw
        .trim()
        .split(|c: char| c.is_ascii_whitespace() || c == ',' || c == '-')
        .filter(|t| !t.is_empty())
        .collect();
    // Skip optional weekday token.
    let rest = if tokens.len() >= 5 && parse_month(tokens[0]).is_none() && tokens[0].bytes().all(|b| b.is_ascii_alphabetic()) {
        &tokens[1..]
    } else {
        &tokens[..]
    };

    if rest.len() < 4 {
        return None;
    }

    let (day, month, year, time_tok) = if let Some(m) = parse_month(rest[0]) {
        // asctime: `Nov 6 08:49:37 1994`
        (
            rest[1].parse::<u32>().ok()?,
            m,
            rest[3].parse::<i64>().ok()?,
            rest[2],
        )
    } else {
        // RFC 1123 / RFC 850: `26 Jul 2025 06:38:43 GMT` or `06 Nov 94 08:49:37 GMT`
        (
            rest[0].parse::<u32>().ok()?,
            parse_month(rest[1])?,
            rest[2].parse::<i64>().ok()?,
            rest[3],
        )
    };

    let mut time_parts = time_tok.split(':');
    let hour = time_parts.next()?.parse::<u64>().ok()?;
    let minute = time_parts.next()?.parse::<u64>().ok()?;
    let second = time_parts.next()?.parse::<u64>().ok()?;
    if hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }

    let normalized_year = if (0..100).contains(&year) {
        if year < 70 {
            2000 + year
        } else {
            1900 + year
        }
    } else {
        year
    };
    if normalized_year < 1970 || day == 0 || day > days_in_month(normalized_year, month) {
        return None;
    }

    let days = days_from_civil(normalized_year, month, day);
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn parse_month(tok: &str) -> Option<u32> {
    if tok.len() < 3 {
        return None;
    }
    match tok[..3].to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Clone, Debug)]
    pub(crate) struct RecordedRequest {
        pub(crate) request_line: String,
        pub(crate) headers: HashMap<String, String>,
        pub(crate) body: String,
    }

    pub(crate) struct MockResponse {
        pub(crate) status: u16,
        pub(crate) headers: Vec<(&'static str, String)>,
        pub(crate) body: String,
    }

    pub(crate) async fn spawn_mock_server<F>(
        handler: F,
    ) -> (String, Arc<std::sync::Mutex<Vec<RecordedRequest>>>)
    where
        F: Fn(&RecordedRequest, usize) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);
        let counter = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let recorded = Arc::clone(&recorded_clone);
                let counter = Arc::clone(&counter);
                let handler = Arc::clone(&handler);

                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(2048);
                    let mut chunk = [0u8; 1024];
                    let header_end = loop {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };

                    let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let mut lines = header_text.split("\r\n");
                    let request_line = lines.next().unwrap_or_default().to_string();
                    let mut headers = HashMap::new();
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                        }
                    }

                    let content_len = headers
                        .get("content-length")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    let mut body_bytes = buf[header_end + 4..].to_vec();
                    while body_bytes.len() < content_len {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        body_bytes.extend_from_slice(&chunk[..n]);
                    }
                    body_bytes.truncate(content_len);

                    let req = RecordedRequest {
                        request_line,
                        headers,
                        body: String::from_utf8_lossy(&body_bytes).into_owned(),
                    };
                    let idx = counter.fetch_add(1, Ordering::SeqCst);
                    recorded.lock().unwrap().push(req.clone());

                    let resp = handler(&req, idx);
                    let reason = match resp.status {
                        200 => "OK",
                        412 => "Precondition Failed",
                        500 => "Internal Server Error",
                        _ => "Status",
                    };
                    let mut raw = format!(
                        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp.status,
                        reason,
                        resp.body.len()
                    );
                    for (k, v) in resp.headers {
                        raw.push_str(&format!("{k}: {v}\r\n"));
                    }
                    raw.push_str("\r\n");
                    raw.push_str(&resp.body);
                    let _ = socket.write_all(raw.as_bytes()).await;
                });
            }
        });

        (format!("http://{addr}"), recorded)
    }

    #[test]
    fn detects_v_voucher_risk_control_response() {
        let payload = serde_json::json!({"code": 0, "data": {"v_voucher": "voucher_xyz"}});
        assert!(matches!(
            BiliClient::extract_data(payload),
            Err(BiliError::RiskControl(_))
        ));
    }

    #[test]
    fn extract_data_maps_bilibili_error_codes() {
        let risk = serde_json::json!({"code": -352, "message": "risk"});
        assert!(matches!(BiliClient::extract_data(risk), Err(BiliError::RiskControl(_))));

        let blocked = serde_json::json!({"code": -412, "message": "blocked"});
        assert!(matches!(BiliClient::extract_data(blocked), Err(BiliError::RiskControl(_))));

        let unauth = serde_json::json!({"code": -101, "message": "not logged in"});
        assert!(matches!(
            BiliClient::extract_data(unauth),
            Err(BiliError::NotAuthenticated(_))
        ));

        let not_found = serde_json::json!({"code": -404, "message": "gone"});
        assert!(matches!(
            BiliClient::extract_data(not_found),
            Err(BiliError::NotFound(_))
        ));

        let ok = serde_json::json!({"code": 0, "data": {"v_voucher": "ok", "result": [1]}});
        assert_eq!(
            BiliClient::extract_data(ok).unwrap(),
            serde_json::json!({"v_voucher": "ok", "result": [1]})
        );
    }

    #[test]
    fn device_identity_and_ticket_hmac_format() {
        let uuid = generate_uuid().unwrap();
        assert!(uuid.ends_with("infoc"));
        assert_eq!(uuid.len(), 36 + 5 + 5);
        assert_eq!(&uuid[14..15], "4");
        assert!(matches!(&uuid[19..20], "8" | "9" | "A" | "B"));

        let lsid = generate_b_lsid(0x1234_5678).unwrap();
        assert_eq!(lsid.len(), 16);
        assert!(lsid.starts_with("12345678"));

        // HMAC-SHA256("XgwSnGZ1p", "ts1702204169")
        let sig = ticket_hex_sign(1702204169);
        assert_eq!(sig.len(), 64);
        assert!(sig.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }

    #[test]
    fn debug_impls_redact_cookies_and_secrets() {
        let client = BiliClient::new().unwrap();
        client.set_session_cookies([
            ("SESSDATA", "super_secret_sess"),
            ("bili_jct", "csrf_secret"),
            ("buvid3", "buvid3_secret_val"),
            ("buvid4", "buvid4_secret_val"),
            ("bili_ticket", "ticket_secret_val"),
            ("DedeUserID", "uid_secret_val"),
        ]);

        let headers = client.stream_headers();
        assert!(headers.cookie.as_deref().unwrap().contains("SESSDATA=super_secret_sess"));

        let headers_dbg = format!("{headers:?}");
        assert!(!headers_dbg.contains("super_secret_sess"));
        assert!(!headers_dbg.contains("buvid3_secret_val"));
        assert!(!headers_dbg.contains("buvid4_secret_val"));
        assert!(headers_dbg.contains("<redacted>"));

        let client_dbg = format!("{client:?}");
        assert!(!client_dbg.contains("super_secret_sess"));
        assert!(!client_dbg.contains("csrf_secret"));
        assert!(!client_dbg.contains("buvid3_secret_val"));
        assert!(!client_dbg.contains("buvid4_secret_val"));
        assert!(!client_dbg.contains("ticket_secret_val"));
        assert!(!client_dbg.contains("uid_secret_val"));
    }

    #[test]
    fn redact_sensitive_masks_cookie_query_and_json_formats() {
        let cookie_line = "Cookie: SESSDATA=12345%2C1700000000%2Cabc*99; bili_jct=csrf_tok_1; buvid3=B3_SECRET; buvid4=B4_SECRET; bili_ticket=jwt.payload.sig; refresh_token=rt_secret_xyz; DedeUserID=987654321; lang=zh-CN";
        let redacted_cookie = redact_sensitive(cookie_line);
        for secret in [
            "12345%2C1700000000%2Cabc*99",
            "csrf_tok_1",
            "B3_SECRET",
            "B4_SECRET",
            "jwt.payload.sig",
            "rt_secret_xyz",
            "987654321",
        ] {
            assert!(
                !redacted_cookie.contains(secret),
                "secret {secret} leaked in {redacted_cookie}"
            );
        }
        assert_eq!(
            redacted_cookie,
            "Cookie: SESSDATA=<redacted>; bili_jct=<redacted>; buvid3=<redacted>; buvid4=<redacted>; bili_ticket=<redacted>; refresh_token=<redacted>; DedeUserID=<redacted>; lang=zh-CN"
        );

        let query = "https://passport.bilibili.com/refresh?refresh_token=rt_val&bili_jct=jct_val&source=main_web";
        assert_eq!(
            redact_sensitive(query),
            "https://passport.bilibili.com/refresh?refresh_token=<redacted>&bili_jct=<redacted>&source=main_web"
        );

        let json_payload = r#"{"SESSDATA":"sess_json","bili_jct": "jct_json","buvid3":"b3_json","buvid4": "b4_json","bili_ticket":"tkt_json","refresh_token": "rt_json","DedeUserID":"424242","bili_ticket_expires":"1700000000","title":"keep"}"#;
        let redacted_json = redact_sensitive(json_payload);
        for secret in [
            "sess_json",
            "jct_json",
            "b3_json",
            "b4_json",
            "tkt_json",
            "rt_json",
            "424242",
        ] {
            assert!(
                !redacted_json.contains(secret),
                "secret {secret} leaked in {redacted_json}"
            );
        }
        assert!(redacted_json.contains(r#""SESSDATA":"<redacted>""#));
        assert!(redacted_json.contains(r#""bili_jct": "<redacted>""#));
        assert!(redacted_json.contains(r#""buvid3":"<redacted>""#));
        assert!(redacted_json.contains(r#""buvid4": "<redacted>""#));
        assert!(redacted_json.contains(r#""bili_ticket":"<redacted>""#));
        assert!(redacted_json.contains(r#""refresh_token": "<redacted>""#));
        assert!(redacted_json.contains(r#""DedeUserID":"<redacted>""#));
        assert!(redacted_json.contains(r#""bili_ticket_expires":"1700000000""#));
        assert!(redacted_json.contains(r#""title":"keep""#));

        // Escaped quotes inside JSON value and adjacent non-ASCII UTF-8 text.
        let escaped_and_utf8 =
            r#"日志：{"SESSDATA":"abc\"def\\ghi","title":"稻香"} 结束 SESSDATA=中文后_secret; 完毕"#;
        let redacted_utf8 = redact_sensitive(escaped_and_utf8);
        assert!(!redacted_utf8.contains("abc"));
        assert!(!redacted_utf8.contains("def"));
        assert!(!redacted_utf8.contains("中文后_secret"));
        assert_eq!(
            redacted_utf8,
            r#"日志：{"SESSDATA":"<redacted>","title":"稻香"} 结束 SESSDATA=<redacted>; 完毕"#
        );
    }

    #[test]
    fn cookie_jar_matches_domain_path_expiry_and_preserves_device_cookies() {
        let mut jar = CookieJar::default();
        let now = 1_750_000_000u64;
        let api_url = Url::parse("https://api.bilibili.com/x/web-interface/view").unwrap();
        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            SET_COOKIE,
            HeaderValue::from_static(
                "buvid3=abc; Domain=.bilibili.com; Path=/; Expires=Sat, 26 Jul 2025 06:38:43 GMT; Secure, SESSDATA=secret; Domain=.bilibili.com; Path=/; HttpOnly",
            ),
        );
        jar.ingest(&api_url, &hdrs, now);

        let cookie_hdr = jar.cookie_header_for(&api_url, now).unwrap();
        assert!(cookie_hdr.contains("SESSDATA=secret"));
        assert!(cookie_hdr.contains("buvid3=abc"));

        // Different domain must not receive bilibili.com cookies.
        let other_url = Url::parse("https://example.com/").unwrap();
        assert!(jar.cookie_header_for(&other_url, now).is_none());

        // Clear session removes SESSDATA but preserves buvid3.
        jar.clear_session();
        let after = jar.cookie_header_for(&api_url, now).unwrap();
        assert!(!after.contains("SESSDATA"));
        assert!(after.contains("buvid3=abc"));

        // HTTP date parser checks RFC 1123 and rejects invalid dates.
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert!(parse_http_date("Sat, 31 Feb 2025 00:00:00 GMT").is_none());
    }

    #[test]
    fn set_cookie_rejects_cross_domain_and_deletes_on_max_age_zero() {
        let mut jar = CookieJar::default();
        let api_url = Url::parse("https://api.bilibili.com/").unwrap();
        let mut hdrs = HeaderMap::new();
        hdrs.append(
            SET_COOKIE,
            HeaderValue::from_static("evil=1; Domain=evil.com; Path=/"),
        );
        hdrs.append(
            SET_COOKIE,
            HeaderValue::from_static("sid=keep; Domain=.bilibili.com; Path=/"),
        );
        jar.ingest(&api_url, &hdrs, 1000);
        assert_eq!(jar.value("evil", 1000), None);
        assert_eq!(jar.value("sid", 1000).as_deref(), Some("keep"));

        let mut del = HeaderMap::new();
        del.append(
            SET_COOKIE,
            HeaderValue::from_static("sid=gone; Domain=.bilibili.com; Path=/; Max-Age=0"),
        );
        jar.ingest(&api_url, &del, 1001);
        assert_eq!(jar.value("sid", 1001), None);
    }

    #[tokio::test]
    async fn bootstrap_device_fetches_buvids_ticket_and_activates() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            if req.request_line.starts_with("GET /x/frontend/finger/spi ") {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"b_3":"B3_TEST","b_4":"B4_TEST"}}"#.into(),
                }
            } else if req
                .request_line
                .starts_with("POST /bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket?")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"ticket":"jwt_ticket","created_at":1700000000,"ttl":259200,"nav":{"img":"https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png","sub":"https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png"}}}"#.into(),
                }
            } else if req.request_line.starts_with("GET / ") {
                MockResponse {
                    status: 200,
                    headers: vec![("Set-Cookie", "b_nut_server=1; Path=/".into())],
                    body: "ok".into(),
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

        let client = BiliClient::with_test_endpoints(base.clone(), base).unwrap();
        client.bootstrap_device().await.unwrap();

        let headers = client.stream_headers();
        let cookie = headers.cookie.unwrap();
        for expected in ["_uuid=", "b_lsid=", "b_nut=", "buvid3=B3_TEST", "buvid4=B4_TEST", "bili_ticket=jwt_ticket", "b_nut_server=1"] {
            assert!(cookie.contains(expected), "missing {expected} in cookie header");
        }

        let reqs = recorded.lock().unwrap().clone();
        assert_eq!(reqs.len(), 3);
        assert!(reqs[0].headers.get("user-agent").unwrap().contains("Firefox/153.0"));
        assert!(!reqs[0].headers.contains_key("origin"));
        assert!(reqs[1].headers.contains_key("origin"));
        assert!(reqs[1].request_line.contains("hexsign="));
        assert!(reqs[2].headers.get("cookie").unwrap().contains("buvid3=B3_TEST"));
        assert!(client.wbi_keys.read().unwrap().is_some());
    }

    #[tokio::test]
    async fn retries_once_with_refreshed_wbi_keys_on_352_412_and_http_412() {
        for failure_mode in ["code_352", "code_412", "http_412", "voucher"] {
            let nav_hits = Arc::new(AtomicUsize::new(0));
            let nav_hits_srv = Arc::clone(&nav_hits);
            let target_hits = Arc::new(AtomicUsize::new(0));
            let target_hits_srv = Arc::clone(&target_hits);
            let mode = failure_mode;

            let (base, recorded) = spawn_mock_server(move |req, _| {
                if req.request_line.starts_with("GET /x/web-interface/nav ") {
                    nav_hits_srv.fetch_add(1, Ordering::SeqCst);
                    MockResponse {
                        status: 200,
                        headers: vec![],
                        body: r#"{"code":-101,"data":{"wbi_img":{"img_url":"https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png","sub_url":"https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png"}}}"#.into(),
                    }
                } else {
                    let hit = target_hits_srv.fetch_add(1, Ordering::SeqCst);
                    if hit == 0 {
                        match mode {
                            "code_352" => MockResponse {
                                status: 200,
                                headers: vec![],
                                body: r#"{"code":-352,"message":"risk"}"#.into(),
                            },
                            "code_412" => MockResponse {
                                status: 200,
                                headers: vec![],
                                body: r#"{"code":-412,"message":"blocked"}"#.into(),
                            },
                            "http_412" => MockResponse {
                                status: 412,
                                headers: vec![],
                                body: "blocked".into(),
                            },
                            _ => MockResponse {
                                status: 200,
                                headers: vec![],
                                body: r#"{"code":0,"data":{"v_voucher":"v_123"}}"#.into(),
                            },
                        }
                    } else {
                        MockResponse {
                            status: 200,
                            headers: vec![],
                            body: r#"{"code":0,"data":{"ok":true}}"#.into(),
                        }
                    }
                }
            })
            .await;

            let client = BiliClient::with_test_endpoints(base.clone(), base).unwrap();
            let resp = client
                .get_json("/x/web-interface/view", &[("bvid", "BV1xx411c7mD")], false)
                .await
                .unwrap();
            assert_eq!(BiliClient::extract_data(resp).unwrap(), serde_json::json!({"ok": true}));
            assert_eq!(nav_hits.load(Ordering::SeqCst), 1, "mode={mode}");
            assert_eq!(target_hits.load(Ordering::SeqCst), 2, "mode={mode}");

            let reqs = recorded.lock().unwrap().clone();
            let target_reqs: Vec<_> = reqs
                .iter()
                .filter(|r| r.request_line.contains("/x/web-interface/view"))
                .collect();
            assert!(!target_reqs[0].request_line.contains("w_rid="), "mode={mode}");
            assert!(target_reqs[1].request_line.contains("w_rid="), "mode={mode}");
        }
    }

    #[tokio::test]
    async fn post_form_includes_origin_and_csrf_cookie() {
        let (base, recorded) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![],
            body: r#"{"code":0,"data":{"done":true}}"#.into(),
        })
        .await;

        let client = BiliClient::with_test_endpoints(base.clone(), base.clone()).unwrap();
        client.set_session_cookies([("bili_jct", "csrf_tok"), ("SESSDATA", "sess_tok")]);

        let resp = client
            .post_form("/x/v3/fav/resource/deal", &[("rid", "42"), ("type", "2")])
            .await
            .unwrap();
        assert_eq!(resp["code"], 0);

        let reqs = recorded.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].headers.get("origin").map(String::as_str), Some(base.as_str()));
        assert_eq!(
            reqs[0].headers.get("content-type").map(String::as_str),
            Some("application/x-www-form-urlencoded")
        );
        assert!(reqs[0].body.contains("rid=42"));
        assert!(reqs[0].body.contains("type=2"));
        assert!(reqs[0].body.contains("csrf=csrf_tok"));
        assert!(reqs[0].headers.get("cookie").unwrap().contains("SESSDATA=sess_tok"));
    }

    #[tokio::test]
    async fn persistent_412_stops_after_single_wbi_retry() {
        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_hits_srv = Arc::clone(&target_hits);
        let (base, _) = spawn_mock_server(move |req, _| {
            if req.request_line.starts_with("GET /x/web-interface/nav ") {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":-101,"data":{"wbi_img":{"img_url":"https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png","sub_url":"https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png"}}}"#.into(),
                }
            } else {
                target_hits_srv.fetch_add(1, Ordering::SeqCst);
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"v_voucher":"always"}}"#.into(),
                }
            }
        })
        .await;

        let client = BiliClient::with_test_endpoints(base.clone(), base).unwrap();
        let err = client.get_json("/x/test", &[], false).await;
        assert!(matches!(err, Err(BiliError::RiskControl(_))));
        assert_eq!(target_hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn bootstrap_ticket_missing_created_at_defaults_to_now_and_stays_valid() {
        let ticket_hits = Arc::new(AtomicUsize::new(0));
        let ticket_hits_srv = Arc::clone(&ticket_hits);
        let (base, _) = spawn_mock_server(move |req, _| {
            if req.request_line.starts_with("GET /x/frontend/finger/spi ") {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"b_3":"B3_FALLBACK","b_4":"B4_FALLBACK"}}"#.into(),
                }
            } else if req
                .request_line
                .starts_with("POST /bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket?")
            {
                ticket_hits_srv.fetch_add(1, Ordering::SeqCst);
                MockResponse {
                    status: 200,
                    headers: vec![],
                    // Omit created_at to verify fallback to `ts` instead of 0.
                    body: r#"{"code":0,"data":{"ticket":"jwt_no_created_at","ttl":3600}}"#.into(),
                }
            } else {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"ok":true}}"#.into(),
                }
            }
        })
        .await;

        let client = BiliClient::with_test_endpoints_lazy(base.clone(), base).unwrap();
        client.bootstrap_device().await.unwrap();
        assert!(client.has_valid_ticket(unix_seconds()));
        assert_eq!(ticket_hits.load(Ordering::SeqCst), 1);

        // Subsequent API call sees valid ticket and must not re-fetch GenWebTicket.
        let _ = client.get_json("/x/test", &[], false).await.unwrap();
        assert_eq!(ticket_hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn lazy_bootstrap_deduplicates_concurrent_calls_and_recovers_after_offline() {
        let online = Arc::new(AtomicBool::new(false));
        let online_srv = Arc::clone(&online);
        let spi_hits = Arc::new(AtomicUsize::new(0));
        let spi_hits_srv = Arc::clone(&spi_hits);
        let ticket_hits = Arc::new(AtomicUsize::new(0));
        let ticket_hits_srv = Arc::clone(&ticket_hits);
        let activate_hits = Arc::new(AtomicUsize::new(0));
        let activate_hits_srv = Arc::clone(&activate_hits);

        let (base, _) = spawn_mock_server(move |req, _| {
            if !online_srv.load(Ordering::SeqCst) {
                return MockResponse {
                    status: 500,
                    headers: vec![],
                    body: "offline".into(),
                };
            }
            if req.request_line.starts_with("GET /x/frontend/finger/spi ") {
                spi_hits_srv.fetch_add(1, Ordering::SeqCst);
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"b_3":"B3_LAZY","b_4":"B4_LAZY"}}"#.into(),
                }
            } else if req
                .request_line
                .starts_with("POST /bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket?")
            {
                ticket_hits_srv.fetch_add(1, Ordering::SeqCst);
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"ticket":"jwt_lazy","ttl":3600}}"#.into(),
                }
            } else if req.request_line.starts_with("GET / ") {
                activate_hits_srv.fetch_add(1, Ordering::SeqCst);
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: "ok".into(),
                }
            } else {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"ok":true}}"#.into(),
                }
            }
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints_lazy(base.clone(), base).unwrap());
        // Offline startup bootstrap fails non-fatally without marking client bootstrapped.
        assert!(client.bootstrap_device().await.is_err());
        assert!(!client.is_bootstrapped(unix_seconds()));

        // Going online later lets concurrent API calls lazily bootstrap exactly once.
        online.store(true, Ordering::SeqCst);
        let c1 = Arc::clone(&client);
        let c2 = Arc::clone(&client);
        let c3 = Arc::clone(&client);
        let (r1, r2, r3) = tokio::join!(
            c1.get_json("/x/test", &[], false),
            c2.get_json("/x/test", &[], false),
            c3.get_json("/x/test", &[], false),
        );
        assert!(r1.is_ok() && r2.is_ok() && r3.is_ok());
        assert_eq!(spi_hits.load(Ordering::SeqCst), 1);
        assert_eq!(ticket_hits.load(Ordering::SeqCst), 1);
        assert_eq!(activate_hits.load(Ordering::SeqCst), 1);
        assert_eq!(client.cookie_value("buvid3").as_deref(), Some("B3_LAZY"));
        assert_eq!(
            client.cookie_value("bili_ticket").as_deref(),
            Some("jwt_lazy")
        );
    }
}

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc};

use crate::auth::keyring::{CredentialStore, StoredCredentials};
use crate::auth::qr::{nav_data_to_auth_status, required_non_empty_str};
use crate::bili::client::BiliClient;
use crate::bili::wbi::to_lower_hex;
use crate::error::{BiliError, Result};
use crate::models::AuthStatus;

/// Default timeout for waiting on the browser-assisted Geetest callback.
pub const DEFAULT_GEETEST_TIMEOUT: Duration = Duration::from_secs(180);

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024;
const PER_CONN_READ_TIMEOUT: Duration = Duration::from_secs(5);
const GEETEST_SCRIPT_URL: &str = "https://static.geetest.com/static/js/gt.0.4.9.js";
const SMS_SUCCESS_MESSAGE: &str = "验证成功，请返回 BiliMusic 终端输入短信验证码，可关闭此标签页";

/// Geetest GT3 challenge returned by `/x/passport-login/captcha?source=main_web`.
#[derive(Clone, PartialEq, Eq)]
pub struct GeetestChallenge {
    pub token: String,
    pub gt: String,
    pub challenge: String,
}

impl fmt::Debug for GeetestChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeetestChallenge")
            .field("token", &"<redacted>")
            .field("gt", &"<redacted>")
            .field("challenge", &"<redacted>")
            .finish()
    }
}

/// Completed Geetest GT3 verification result submitted from the local browser callback.
#[derive(Clone, PartialEq, Eq)]
pub struct GeetestResult {
    pub challenge: String,
    pub validate: String,
    pub seccode: String,
}

impl fmt::Debug for GeetestResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeetestResult")
            .field("challenge", &"<redacted>")
            .field("validate", &"<redacted>")
            .field("seccode", &"<redacted>")
            .finish()
    }
}

/// Token returned by `/x/passport-login/web/sms/send` required to submit the SMS code.
#[derive(Clone, PartialEq, Eq)]
pub struct SmsSendResult {
    pub captcha_key: String,
}

impl fmt::Debug for SmsSendResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsSendResult")
            .field("captcha_key", &"<redacted>")
            .finish()
    }
}

/// Browser-assisted Geetest GT3 + SMS login service for Bilibili web passport APIs.
#[derive(Clone)]
pub struct SmsAuthService {
    client: Arc<BiliClient>,
    store: Arc<dyn CredentialStore>,
    auth_epoch: Arc<AtomicU64>,
    mutation_lock: Arc<Mutex<()>>,
}

impl fmt::Debug for SmsAuthService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsAuthService")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

impl SmsAuthService {
    pub fn new(client: Arc<BiliClient>, store: Arc<dyn CredentialStore>) -> Self {
        Self::with_shared_sync(
            client,
            store,
            Arc::new(AtomicU64::new(0)),
            Arc::new(Mutex::new(())),
        )
    }

    pub fn with_shared_sync(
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

    /// Monotonic epoch shared with any sibling `QrAuthService`.
    pub fn auth_epoch(&self) -> u64 {
        self.auth_epoch.load(Ordering::Acquire)
    }

    /// Request a Geetest GT3 challenge from `passport.bilibili.com`.
    pub async fn start_captcha(&self) -> Result<GeetestChallenge> {
        let json = self
            .client
            .passport_get_json("/x/passport-login/captcha", &[("source", "main_web")])
            .await?;
        let data = BiliClient::extract_data(json)?;
        let token = required_non_empty_str(&data, "token", "captcha")?;
        let geetest = data
            .get("geetest")
            .ok_or_else(|| BiliError::Upstream("captcha missing geetest".into()))?;
        let gt = required_non_empty_str(geetest, "gt", "captcha.geetest")?;
        let challenge = required_non_empty_str(geetest, "challenge", "captcha.geetest")?;
        Ok(GeetestChallenge {
            token,
            gt,
            challenge,
        })
    }

    /// Start a one-shot loopback callback server, launch the system browser via
    /// `xdg-open`, and wait up to `timeout` for the Geetest GT3 result.
    pub async fn run_browser_geetest(
        &self,
        challenge: &GeetestChallenge,
        timeout: Duration,
    ) -> Result<GeetestResult> {
        self.run_browser_geetest_with_opener(challenge, timeout, open_browser_xdg)
            .await
    }

    /// Like [`Self::run_browser_geetest`], with an injectable URL opener for offline tests.
    pub async fn run_browser_geetest_with_opener<F>(
        &self,
        challenge: &GeetestChallenge,
        timeout: Duration,
        opener: F,
    ) -> Result<GeetestResult>
    where
        F: FnOnce(&str) -> Result<()>,
    {
        if challenge.gt.trim().is_empty() || challenge.challenge.trim().is_empty() {
            return Err(BiliError::InvalidArgument(
                "Geetest gt 和 challenge 不能为空".into(),
            ));
        }

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = generate_state_token()?;
        let url = format!("http://{addr}/?state={state}");
        let html = render_geetest_html(&challenge.gt, &challenge.challenge, &state);

        opener(&url)?;

        match tokio::time::timeout(timeout, serve_geetest_callback(listener, state, html)).await {
            Ok(result) => result,
            Err(_) => Err(BiliError::Upstream("人机验证超时".into())),
        }
    }

    /// Send an SMS login verification code using a solved Geetest GT3 result.
    pub async fn send_sms(
        &self,
        country_cid: &str,
        phone: &str,
        challenge: &GeetestChallenge,
        result: &GeetestResult,
    ) -> Result<SmsSendResult> {
        let cid = country_cid.trim();
        let tel = phone.trim();
        let token = challenge.token.trim();
        let geetest_challenge = result.challenge.trim();
        let validate = result.validate.trim();
        let seccode = result.seccode.trim();

        if tel.is_empty() {
            return Err(BiliError::InvalidArgument("手机号不能为空".into()));
        }
        if cid.is_empty() {
            return Err(BiliError::InvalidArgument("国家/地区代码不能为空".into()));
        }
        if token.is_empty()
            || geetest_challenge.is_empty()
            || validate.is_empty()
            || seccode.is_empty()
        {
            return Err(BiliError::InvalidArgument("人机验证参数不完整".into()));
        }

        let json = self
            .client
            .passport_post_form_raw(
                "/x/passport-login/web/sms/send",
                &[
                    ("cid", cid),
                    ("tel", tel),
                    ("source", "main-fe-header"),
                    ("token", token),
                    ("challenge", geetest_challenge),
                    ("validate", validate),
                    ("seccode", seccode),
                ],
                false,
            )
            .await?;
        let data = BiliClient::extract_data(json)?;
        let captcha_key = required_non_empty_str(&data, "captcha_key", "sms/send")?;
        Ok(SmsSendResult { captcha_key })
    }

    /// Complete SMS login, persist credentials to the store under `mutation_lock`,
    /// bump the shared `auth_epoch`, and fetch profile metadata from `/x/web-interface/nav`.
    pub async fn submit_sms(
        &self,
        country_cid: &str,
        phone: &str,
        code: &str,
        captcha_key: &str,
    ) -> Result<AuthStatus> {
        let cid = country_cid.trim();
        let tel = phone.trim();
        let code = code.trim();
        let captcha_key = captcha_key.trim();

        if cid.is_empty() {
            return Err(BiliError::InvalidArgument("国家/地区代码不能为空".into()));
        }
        if tel.is_empty() {
            return Err(BiliError::InvalidArgument("手机号不能为空".into()));
        }
        if code.is_empty() {
            return Err(BiliError::InvalidArgument("短信验证码不能为空".into()));
        }
        if captcha_key.is_empty() {
            return Err(BiliError::InvalidArgument("captcha_key 不能为空".into()));
        }

        let guard = self.mutation_lock.lock().await;
        let prev_session = self.snapshot_session_cookies();
        let json = match self
            .client
            .passport_post_form_raw(
                "/x/passport-login/web/login/sms",
                &[
                    ("cid", cid),
                    ("tel", tel),
                    ("code", code),
                    ("source", "main-fe-header"),
                    ("captcha_key", captcha_key),
                    ("go_url", "https://www.bilibili.com/"),
                ],
                false,
            )
            .await
        {
            Ok(json) => json,
            Err(err) => {
                self.rollback_session_cookies(&prev_session);
                return Err(err);
            }
        };
        let data = match BiliClient::extract_data(json) {
            Ok(data) => data,
            Err(err) => {
                self.rollback_session_cookies(&prev_session);
                return Err(err);
            }
        };

        let Some(sessdata) = self
            .client
            .cookie_value("SESSDATA")
            .filter(|s| !s.is_empty())
        else {
            self.rollback_session_cookies(&prev_session);
            return Err(BiliError::Upstream(
                "短信登录成功但未返回 SESSDATA Cookie".into(),
            ));
        };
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
            dede_user_id: dede_user_id.clone(),
            refresh_token,
        };
        if let Err(err) = self.store.save(&creds).await {
            self.rollback_session_cookies(&prev_session);
            return Err(err);
        }
        self.auth_epoch.fetch_add(1, Ordering::AcqRel);
        drop(guard);

        if let Some(status) = self.fetch_nav_status(&dede_user_id).await {
            return Ok(status);
        }
        Ok(AuthStatus {
            logged_in: true,
            uid: (!dede_user_id.is_empty()).then_some(dede_user_id),
            username: None,
            avatar_url: None,
            degraded_reason: None,
        })
    }

    fn snapshot_session_cookies(&self) -> Vec<(&'static str, String)> {
        ["SESSDATA", "bili_jct", "DedeUserID"]
            .into_iter()
            .filter_map(|name| self.client.cookie_value(name).map(|val| (name, val)))
            .collect()
    }

    fn rollback_session_cookies(&self, prev: &[(&'static str, String)]) {
        self.client.clear_session_cookies();
        if !prev.is_empty() {
            self.client
                .set_session_cookies(prev.iter().map(|(k, v)| (*k, v.as_str())));
        }
    }

    async fn fetch_nav_status(&self, fallback_uid: &str) -> Option<AuthStatus> {
        let json = self
            .client
            .get_json("/x/web-interface/nav", &[], false)
            .await
            .ok()?;
        let data = BiliClient::extract_data(json).ok()?;
        if data.get("isLogin").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        Some(nav_data_to_auth_status(&data, fallback_uid))
    }
}

#[derive(Deserialize)]
struct GeetestCallbackPayload {
    state: String,
    geetest_challenge: String,
    geetest_validate: String,
    geetest_seccode: String,
}

struct ParsedHttpRequest {
    method: String,
    target: String,
    body: Vec<u8>,
}

enum ReadRequestError {
    BadRequest,
    PayloadTooLarge,
    Io,
}

fn generate_state_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)
        .map_err(|err| BiliError::Internal(format!("failed to generate random state: {err}")))?;
    Ok(to_lower_hex(&bytes))
}

fn open_browser_xdg(url: &str) -> Result<()> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| BiliError::Internal(format!("无法打开浏览器完成人机验证: {err}")))
}

async fn serve_geetest_callback(
    listener: TcpListener,
    expected_state: String,
    html: String,
) -> Result<GeetestResult> {
    let expected_state = Arc::new(expected_state);
    let html = Arc::new(html);
    let claimed = Arc::new(AtomicBool::new(false));
    let (tx, mut rx) = mpsc::channel::<GeetestResult>(1);

    loop {
        tokio::select! {
            biased;
            maybe_result = rx.recv() => {
                return maybe_result
                    .ok_or_else(|| BiliError::Upstream("人机验证回调通道异常关闭".into()));
            }
            accept_res = listener.accept() => {
                let (stream, _) = accept_res?;
                let expected_state = Arc::clone(&expected_state);
                let html = Arc::clone(&html);
                let claimed = Arc::clone(&claimed);
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(stream, &expected_state, &html, &claimed, tx).await;
                });
            }
        }
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    expected_state: &str,
    html: &str,
    claimed: &AtomicBool,
    tx: mpsc::Sender<GeetestResult>,
) -> std::io::Result<()> {
    let req = match tokio::time::timeout(PER_CONN_READ_TIMEOUT, read_http_request(&mut stream)).await
    {
        Ok(Ok(req)) => req,
        Ok(Err(ReadRequestError::BadRequest)) => {
            return write_response(
                &mut stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                b"bad request",
            )
            .await;
        }
        Ok(Err(ReadRequestError::PayloadTooLarge)) => {
            return write_response(
                &mut stream,
                413,
                "Payload Too Large",
                "text/plain; charset=utf-8",
                b"payload too large",
            )
            .await;
        }
        Ok(Err(ReadRequestError::Io)) | Err(_) => return Ok(()),
    };

    let (path, query) = match req.target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (req.target.as_str(), ""),
    };

    match (req.method.as_str(), path) {
        ("GET", "/") => {
            let state = query_param(query, "state").unwrap_or_default();
            if !constant_time_eq(state, expected_state) {
                return write_response(
                    &mut stream,
                    403,
                    "Forbidden",
                    "text/plain; charset=utf-8",
                    b"invalid state",
                )
                .await;
            }
            write_response(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                html.as_bytes(),
            )
            .await
        }
        ("GET", "/favicon.ico") => {
            write_response(&mut stream, 204, "No Content", "text/plain; charset=utf-8", b"").await
        }
        ("POST", "/callback") => {
            let Ok(payload) = serde_json::from_slice::<GeetestCallbackPayload>(&req.body) else {
                return write_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    "application/json",
                    br#"{"ok":false,"error":"invalid json"}"#,
                )
                .await;
            };
            if !constant_time_eq(&payload.state, expected_state) {
                return write_response(
                    &mut stream,
                    403,
                    "Forbidden",
                    "application/json",
                    br#"{"ok":false,"error":"invalid state"}"#,
                )
                .await;
            }
            let challenge = payload.geetest_challenge.trim();
            let validate = payload.geetest_validate.trim();
            let seccode = payload.geetest_seccode.trim();
            if challenge.is_empty() || validate.is_empty() || seccode.is_empty() {
                return write_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    "application/json",
                    br#"{"ok":false,"error":"missing geetest fields"}"#,
                )
                .await;
            }

            if claimed.swap(true, Ordering::AcqRel) {
                return write_response(
                    &mut stream,
                    409,
                    "Conflict",
                    "application/json",
                    br#"{"ok":false,"error":"already completed"}"#,
                )
                .await;
            }

            let write_res = write_response(
                &mut stream,
                200,
                "OK",
                "application/json",
                br#"{"ok":true}"#,
            )
            .await;
            let _ = tx.try_send(GeetestResult {
                challenge: challenge.to_string(),
                validate: validate.to_string(),
                seccode: seccode.to_string(),
            });
            write_res
        }
        _ => {
            write_response(
                &mut stream,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"not found",
            )
            .await
        }
    }
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> std::result::Result<ParsedHttpRequest, ReadRequestError> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];

    let header_end = loop {
        let n = stream.read(&mut chunk).await.map_err(|_| ReadRequestError::Io)?;
        if n == 0 {
            return Err(ReadRequestError::Io);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            if pos > MAX_HEADER_BYTES {
                return Err(ReadRequestError::BadRequest);
            }
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(ReadRequestError::BadRequest);
        }
    };

    let header_text =
        std::str::from_utf8(&buf[..header_end]).map_err(|_| ReadRequestError::BadRequest)?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().ok_or(ReadRequestError::BadRequest)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or(ReadRequestError::BadRequest)?.to_string();
    let target = parts.next().ok_or(ReadRequestError::BadRequest)?.to_string();
    let _version = parts.next().ok_or(ReadRequestError::BadRequest)?;

    let mut content_len = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_len = value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| ReadRequestError::BadRequest)?;
            }
        }
    }
    if content_len > MAX_BODY_BYTES {
        return Err(ReadRequestError::PayloadTooLarge);
    }

    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut chunk).await.map_err(|_| ReadRequestError::Io)?;
        if n == 0 {
            return Err(ReadRequestError::BadRequest);
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_BODY_BYTES {
            return Err(ReadRequestError::PayloadTooLarge);
        }
    }
    body.truncate(content_len);

    Ok(ParsedHttpRequest {
        method,
        target,
        body,
    })
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
Content-Type: {content_type}\r\n\
Content-Length: {}\r\n\
Cache-Control: no-store\r\n\
X-Content-Type-Options: nosniff\r\n\
Referrer-Policy: no-referrer\r\n\
Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then_some(v)
    })
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn escape_js_string(value: &str) -> String {
    let json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    json.replace('<', r"\u003c")
        .replace('>', r"\u003e")
        .replace('&', r"\u0026")
        .replace('\u{2028}', r"\u2028")
        .replace('\u{2029}', r"\u2029")
}

fn render_geetest_html(gt: &str, challenge: &str, state: &str) -> String {
    let gt_js = escape_js_string(gt);
    let challenge_js = escape_js_string(challenge);
    let state_js = escape_js_string(state);

    format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>BiliMusic 短信登录人机验证</title>
  <style>
    :root {{ color-scheme: light dark; }}
    body {{
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Noto Sans CJK SC", sans-serif;
      display: flex;
      align-items: center;
      justify-content: center;
      min-height: 100vh;
      margin: 0;
      padding: 24px;
      box-sizing: border-box;
      background: #f5f5f7;
      color: #1d1d1f;
    }}
    @media (prefers-color-scheme: dark) {{
      body {{ background: #1c1c1e; color: #f5f5f7; }}
      .card {{ background: #2c2c2e; border-color: #3a3a3c; }}
      .hint {{ color: #a1a1a6; }}
    }}
    .card {{
      width: 100%;
      max-width: 420px;
      background: #ffffff;
      border: 1px solid #e5e5ea;
      border-radius: 16px;
      padding: 28px 24px;
      box-shadow: 0 8px 30px rgba(0, 0, 0, 0.08);
      text-align: center;
    }}
    h1 {{ font-size: 20px; margin: 0 0 8px; }}
    .hint {{ font-size: 14px; color: #6e6e73; margin: 0 0 20px; }}
    #captcha {{ display: flex; justify-content: center; min-height: 44px; }}
    #status {{ margin-top: 18px; font-size: 14px; line-height: 1.5; }}
    .ok {{ color: #248a3d; font-weight: 600; }}
    .err {{ color: #d70015; }}
  </style>
  <script src="{GEETEST_SCRIPT_URL}"></script>
</head>
<body>
  <main class="card">
    <h1>BiliMusic 人机验证</h1>
    <p class="hint">请完成下方极验验证，完成后将自动回传至本地终端。</p>
    <div id="captcha"></div>
    <p id="status">正在加载人机验证组件…</p>
  </main>
  <script>
    (function () {{
      var statusEl = document.getElementById("status");
      var stateToken = {state_js};
      if (typeof initGeetest !== "function") {{
        statusEl.className = "err";
        statusEl.textContent = "无法加载极验组件，请检查网络连接后返回 BiliMusic 重试";
        return;
      }}
      initGeetest({{
        gt: {gt_js},
        challenge: {challenge_js},
        product: "popup",
        offline: false,
        lang: "zh-cn"
      }}, function (captchaObj) {{
        captchaObj.appendTo("#captcha");
        captchaObj.onReady(function () {{
          statusEl.textContent = "请点击上方按钮完成验证";
        }});
        captchaObj.onError(function () {{
          statusEl.className = "err";
          statusEl.textContent = "人机验证加载或执行失败，请返回 BiliMusic 重试";
        }});
        captchaObj.onSuccess(function () {{
          var res = captchaObj.getValidate();
          if (!res) {{
            statusEl.className = "err";
            statusEl.textContent = "未获取到验证结果，请返回 BiliMusic 重试";
            return;
          }}
          statusEl.textContent = "正在回传验证结果…";
          fetch("/callback", {{
            method: "POST",
            headers: {{ "Content-Type": "application/json" }},
            body: JSON.stringify({{
              state: stateToken,
              geetest_challenge: res.geetest_challenge || "",
              geetest_validate: res.geetest_validate || "",
              geetest_seccode: res.geetest_seccode || ""
            }})
          }}).then(function (resp) {{
            if (resp.ok) {{
              statusEl.className = "ok";
              statusEl.textContent = "{SMS_SUCCESS_MESSAGE}";
            }} else {{
              statusEl.className = "err";
              statusEl.textContent = "验证结果提交失败，请返回 BiliMusic 重试";
            }}
          }}).catch(function () {{
            statusEl.className = "err";
            statusEl.textContent = "验证结果提交失败，请返回 BiliMusic 重试";
          }});
        }});
      }});
    }})();
  </script>
</body>
</html>
"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::keyring::{MemoryCredentialStore, StoredCredentials};
    use crate::auth::qr::QrAuthService;
    use crate::bili::client::tests::{MockResponse, spawn_mock_server};
    use crate::error::BiliError;
    use tokio::sync::{Notify, oneshot};

    async fn raw_http_request(addr: &str, request: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        (status, head.to_string(), body.to_string())
    }

    fn parse_callback_url(url: &str) -> (String, String) {
        let without_scheme = url.strip_prefix("http://").unwrap();
        let (addr, rest) = without_scheme.split_once('/').unwrap();
        let state = rest.split("state=").nth(1).unwrap();
        (addr.to_string(), state.to_string())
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

    #[test]
    fn debug_impls_redact_secrets() {
        let challenge = GeetestChallenge {
            token: "tok_secret_123".into(),
            gt: "gt_secret_456".into(),
            challenge: "chl_secret_789".into(),
        };
        let challenge_dbg = format!("{challenge:?}");
        assert!(!challenge_dbg.contains("tok_secret_123"));
        assert!(!challenge_dbg.contains("gt_secret_456"));
        assert!(!challenge_dbg.contains("chl_secret_789"));
        assert!(challenge_dbg.contains("<redacted>"));

        let result = GeetestResult {
            challenge: "chl_res_secret".into(),
            validate: "val_secret_123".into(),
            seccode: "sec_secret_456".into(),
        };
        let result_dbg = format!("{result:?}");
        assert!(!result_dbg.contains("chl_res_secret"));
        assert!(!result_dbg.contains("val_secret_123"));
        assert!(!result_dbg.contains("sec_secret_456"));
        assert!(result_dbg.contains("<redacted>"));

        let send = SmsSendResult {
            captcha_key: "ck_secret_999".into(),
        };
        let send_dbg = format!("{send:?}");
        assert!(!send_dbg.contains("ck_secret_999"));
        assert!(send_dbg.contains("<redacted>"));
    }

    #[test]
    fn geetest_html_escapes_script_injection_characters() {
        let html = render_geetest_html("gt</script>\"&", "ch<x>", "st'y");
        assert!(!html.contains("gt</script>"));
        assert!(!html.contains("ch<x>"));
        assert!(html.contains(r"\u003c/script\u003e"));
        assert!(html.contains("https://static.geetest.com/static/js/gt.0.4.9.js"));
        assert!(html.contains("验证成功，请返回 BiliMusic 终端输入短信验证码，可关闭此标签页"));
    }

    #[tokio::test]
    async fn start_captcha_fetches_geetest_challenge_from_passport() {
        let (api_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "api should not be called".into(),
        })
        .await;
        let (passport_base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("GET /x/passport-login/captcha?source=main_web ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"type":"geetest","token":"tok_abc","geetest":{"gt":"gt_123","challenge":"chl_456"}}}"#.into(),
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
        let svc = SmsAuthService::new(client, store);

        let challenge = svc.start_captcha().await.unwrap();
        assert_eq!(challenge.token, "tok_abc");
        assert_eq!(challenge.gt, "gt_123");
        assert_eq!(challenge.challenge, "chl_456");
        assert_eq!(recorded.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn browser_geetest_serves_html_rejects_bad_state_and_completes() {
        let (passport_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "unused".into(),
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
        let svc = SmsAuthService::new(client, Arc::new(MemoryCredentialStore::new()));
        let challenge = GeetestChallenge {
            token: "tok_1".into(),
            gt: "gt_demo".into(),
            challenge: "chl_demo".into(),
        };

        let (url_tx, url_rx) = oneshot::channel::<String>();
        let server_task = tokio::spawn(async move {
            svc.run_browser_geetest_with_opener(&challenge, Duration::from_secs(5), |url| {
                url_tx.send(url.to_string()).unwrap();
                Ok(())
            })
            .await
        });

        let url = url_rx.await.unwrap();
        let (addr, state) = parse_callback_url(&url);
        assert_eq!(state.len(), 32);
        assert!(state.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));

        // GET with wrong state -> 403, server stays alive.
        let (status, _, _) =
            raw_http_request(&addr, "GET /?state=wrong HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .await;
        assert_eq!(status, 403);

        // GET /favicon.ico -> 204, server stays alive.
        let (status, _, _) = raw_http_request(
            &addr,
            "GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(status, 204);

        // GET with valid state -> 200 Simplified Chinese HTML page.
        let get_req = format!(
            "GET /?state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        );
        let (status, head, body) = raw_http_request(&addr, &get_req).await;
        assert_eq!(status, 200);
        assert!(head.to_ascii_lowercase().contains("content-type: text/html; charset=utf-8"));
        assert!(body.contains("https://static.geetest.com/static/js/gt.0.4.9.js"));
        assert!(body.contains("gt_demo"));
        assert!(body.contains("chl_demo"));
        assert!(body.contains("product: \"popup\""));
        assert!(body.contains("验证成功，请返回 BiliMusic 终端输入短信验证码，可关闭此标签页"));

        // POST /callback with wrong state -> 403, server stays alive.
        let bad_payload = r#"{"state":"deadbeef","geetest_challenge":"c","geetest_validate":"v","geetest_seccode":"s"}"#;
        let bad_post = format!(
            "POST /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_payload}",
            bad_payload.len()
        );
        let (status, _, _) = raw_http_request(&addr, &bad_post).await;
        assert_eq!(status, 403);

        // POST /callback with valid state but empty validate -> 400, server stays alive.
        let incomplete_payload = format!(
            r#"{{"state":"{state}","geetest_challenge":"c","geetest_validate":"","geetest_seccode":"s"}}"#
        );
        let incomplete_post = format!(
            "POST /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{incomplete_payload}",
            incomplete_payload.len()
        );
        let (status, _, _) = raw_http_request(&addr, &incomplete_post).await;
        assert_eq!(status, 400);

        // POST /callback with valid state & fields -> 200 and server shuts down.
        let ok_payload = format!(
            r#"{{"state":"{state}","geetest_challenge":"ok_c","geetest_validate":"ok_v","geetest_seccode":"ok_s"}}"#
        );
        let ok_post = format!(
            "POST /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok_payload}",
            ok_payload.len()
        );
        let (status, _, _) = raw_http_request(&addr, &ok_post).await;
        assert_eq!(status, 200);

        let result = server_task.await.unwrap().unwrap();
        assert_eq!(result.challenge, "ok_c");
        assert_eq!(result.validate, "ok_v");
        assert_eq!(result.seccode, "ok_s");

        // Listener must be dropped after completion.
        assert!(TcpStream::connect(&addr).await.is_err());
    }

    #[tokio::test]
    async fn browser_geetest_times_out_and_drops_listener() {
        let (passport_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "unused".into(),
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
        let svc = SmsAuthService::new(client, Arc::new(MemoryCredentialStore::new()));
        let challenge = GeetestChallenge {
            token: "tok_1".into(),
            gt: "gt_demo".into(),
            challenge: "chl_demo".into(),
        };

        let (url_tx, url_rx) = oneshot::channel::<String>();
        let err = svc
            .run_browser_geetest_with_opener(&challenge, Duration::from_millis(150), |url| {
                url_tx.send(url.to_string()).unwrap();
                Ok(())
            })
            .await
            .unwrap_err();

        assert!(matches!(err, BiliError::Upstream(ref msg) if msg.contains("人机验证超时")));
        let url = url_rx.await.unwrap();
        let (addr, _) = parse_callback_url(&url);
        assert!(TcpStream::connect(&addr).await.is_err());
    }

    #[tokio::test]
    async fn send_sms_validates_phone_and_posts_form_without_csrf() {
        let (passport_base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("POST /x/passport-login/web/sms/send ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"captcha_key":"ck_live_123"}}"#.into(),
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
        client.set_session_cookies([("bili_jct", "should_not_send_csrf")]);
        let svc = SmsAuthService::new(client, Arc::new(MemoryCredentialStore::new()));
        let challenge = GeetestChallenge {
            token: "tok_abc".into(),
            gt: "gt_1".into(),
            challenge: "chl_init".into(),
        };
        let result = GeetestResult {
            challenge: "chl_done".into(),
            validate: "val_done".into(),
            seccode: "sec_done|jordan".into(),
        };

        assert!(matches!(
            svc.send_sms("86", "   ", &challenge, &result).await,
            Err(BiliError::InvalidArgument(_))
        ));
        assert_eq!(recorded.lock().unwrap().len(), 0);

        let sent = svc
            .send_sms("86", "13800138000", &challenge, &result)
            .await
            .unwrap();
        assert_eq!(sent.captcha_key, "ck_live_123");

        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        let body = &reqs[0].body;
        assert!(body.contains("cid=86"));
        assert!(body.contains("tel=13800138000"));
        assert!(body.contains("source=main-fe-header"));
        assert!(body.contains("token=tok_abc"));
        assert!(body.contains("challenge=chl_done"));
        assert!(body.contains("validate=val_done"));
        assert!(body.contains("seccode=sec_done%7Cjordan"));
        assert!(!body.contains("csrf="));
    }

    #[tokio::test]
    async fn submit_sms_persists_credentials_bumps_shared_epoch_and_fetches_nav() {
        let (api_base, _) = spawn_mock_server(|req, _| {
            if req.request_line.starts_with("GET /x/web-interface/nav ") {
                let cookie = req
                    .headers
                    .get("cookie")
                    .map(String::as_str)
                    .unwrap_or_default();
                assert!(cookie.contains("SESSDATA=sms_sess"));
                MockResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"code":0,"data":{"isLogin":true,"mid":555666,"uname":"sms_user","face":"//i0.hdslb.com/bfs/face/sms.jpg"}}"#.into(),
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
        let (passport_base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .starts_with("POST /x/passport-login/web/login/sms ")
            {
                MockResponse {
                    status: 200,
                    headers: vec![
                        ("Set-Cookie", "SESSDATA=sms_sess; Path=/; HttpOnly".into()),
                        ("Set-Cookie", "bili_jct=sms_csrf; Path=/".into()),
                        ("Set-Cookie", "DedeUserID=555666; Path=/".into()),
                    ],
                    body: r#"{"code":0,"data":{"status":0,"refresh_token":"sms_rt","url":"https://www.bilibili.com/"}}"#.into(),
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
        let qr = QrAuthService::new(client.clone(), store.clone());
        let (epoch, lock) = qr.shared_sync();
        let sms = SmsAuthService::with_shared_sync(client.clone(), store.clone(), epoch, lock);
        let initial_epoch = qr.auth_epoch();

        let status = sms
            .submit_sms("86", "13800138000", "123456", "ck_live_123")
            .await
            .unwrap();
        assert_eq!(
            status,
            AuthStatus {
                logged_in: true,
                uid: Some("555666".into()),
                username: Some("sms_user".into()),
                avatar_url: Some("https://i0.hdslb.com/bfs/face/sms.jpg".into()),
                degraded_reason: None,
            }
        );
        assert!(qr.auth_epoch() > initial_epoch);
        assert_eq!(sms.auth_epoch(), qr.auth_epoch());
        assert_eq!(
            store.load().await.unwrap(),
            Some(StoredCredentials {
                sessdata: "sms_sess".into(),
                bili_jct: "sms_csrf".into(),
                dede_user_id: "555666".into(),
                refresh_token: "sms_rt".into(),
            })
        );

        let reqs = recorded.lock().unwrap();
        let body = &reqs[0].body;
        assert!(body.contains("cid=86"));
        assert!(body.contains("tel=13800138000"));
        assert!(body.contains("code=123456"));
        assert!(body.contains("source=main-fe-header"));
        assert!(body.contains("captcha_key=ck_live_123"));
        assert!(body.contains("go_url=https%3A%2F%2Fwww.bilibili.com%2F"));
        assert!(!body.contains("csrf="));
    }

    #[tokio::test]
    async fn submit_sms_falls_back_when_nav_fails() {
        let (api_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 500,
            headers: vec![],
            body: "nav down".into(),
        })
        .await;
        let (passport_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![
                ("Set-Cookie", "SESSDATA=sms_sess; Path=/; HttpOnly".into()),
                ("Set-Cookie", "bili_jct=sms_csrf; Path=/".into()),
                ("Set-Cookie", "DedeUserID=555666; Path=/".into()),
            ],
            body: r#"{"code":0,"data":{"refresh_token":"sms_rt"}}"#.into(),
        })
        .await;
        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(api_base.clone(), api_base, passport_base)
                .unwrap(),
        );
        let store = Arc::new(MemoryCredentialStore::new());
        let sms = SmsAuthService::new(client, store.clone());

        let status = sms
            .submit_sms("86", "13800138000", "123456", "ck_1")
            .await
            .unwrap();
        assert_eq!(
            status,
            AuthStatus {
                logged_in: true,
                uid: Some("555666".into()),
                username: None,
                avatar_url: None,
                degraded_reason: None,
            }
        );
        assert!(store.load().await.unwrap().is_some());
    }

    #[tokio::test]
    async fn submit_sms_rolls_back_session_cookies_when_store_save_fails() {
        let (passport_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![
                ("Set-Cookie", "SESSDATA=sms_sess; Path=/; HttpOnly".into()),
                ("Set-Cookie", "bili_jct=sms_csrf; Path=/".into()),
                ("Set-Cookie", "DedeUserID=555666; Path=/".into()),
            ],
            body: r#"{"code":0,"data":{"refresh_token":"sms_rt"}}"#.into(),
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
        let sms = SmsAuthService::new(client.clone(), Arc::new(FailingSaveStore));

        let err = sms
            .submit_sms("86", "13800138000", "123456", "ck_1")
            .await;
        assert!(matches!(err, Err(BiliError::Keyring(_))));
        assert_eq!(client.cookie_value("SESSDATA"), None);
        assert_eq!(client.cookie_value("bili_jct"), None);
        assert_eq!(client.cookie_value("DedeUserID"), None);
        assert_eq!(client.cookie_value("buvid3").as_deref(), Some("keep_device"));
    }

    #[tokio::test]
    async fn stale_restore_session_does_not_wipe_newer_sms_login() {
        let nav_entered = Arc::new(Notify::new());
        let nav_release = Arc::new(Notify::new());
        let nav_entered_srv = Arc::clone(&nav_entered);
        let nav_release_srv = Arc::clone(&nav_release);
        let nav_hit = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let nav_hit_srv = Arc::clone(&nav_hit);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let api_base = format!("http://{addr}");

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let hit = nav_hit_srv.fetch_add(1, Ordering::SeqCst);
                let nav_entered_srv = Arc::clone(&nav_entered_srv);
                let nav_release_srv = Arc::clone(&nav_release_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    let body = if hit == 0 {
                        nav_entered_srv.notify_one();
                        nav_release_srv.notified().await;
                        r#"{"code":-101,"message":"expired"}"#
                    } else {
                        r#"{"code":0,"data":{"isLogin":true,"mid":999,"uname":"sms_fresh"}}"#
                    };
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(raw.as_bytes()).await;
                });
            }
        });

        let (passport_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![
                ("Set-Cookie", "SESSDATA=new_sms_sess; Path=/; HttpOnly".into()),
                ("Set-Cookie", "bili_jct=new_sms_csrf; Path=/".into()),
                ("Set-Cookie", "DedeUserID=999; Path=/".into()),
            ],
            body: r#"{"code":0,"data":{"refresh_token":"new_sms_rt"}}"#.into(),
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
        let qr = QrAuthService::new(client.clone(), store.clone());
        let (epoch, lock) = qr.shared_sync();
        let sms = SmsAuthService::with_shared_sync(client.clone(), store.clone(), epoch, lock);
        let initial_epoch = qr.auth_epoch();

        let restore_qr = qr.clone();
        let restore_task =
            tokio::spawn(async move { restore_qr.restore_session_for_epoch(initial_epoch).await });

        nav_entered.notified().await;

        let status = sms
            .submit_sms("86", "13800138000", "654321", "ck_fresh")
            .await
            .unwrap();
        assert!(status.logged_in);
        assert_eq!(status.username.as_deref(), Some("sms_fresh"));
        assert!(qr.auth_epoch() > initial_epoch);

        nav_release.notify_one();
        let restore_res = restore_task.await.unwrap().unwrap();
        assert_eq!(restore_res, None);

        assert_eq!(
            client.cookie_value("SESSDATA").as_deref(),
            Some("new_sms_sess")
        );
        assert_eq!(
            client.cookie_value("bili_jct").as_deref(),
            Some("new_sms_csrf")
        );
        assert_eq!(
            store.load().await.unwrap(),
            Some(StoredCredentials {
                sessdata: "new_sms_sess".into(),
                bili_jct: "new_sms_csrf".into(),
                dede_user_id: "999".into(),
                refresh_token: "new_sms_rt".into(),
            })
        );
    }

    #[tokio::test]
    async fn submit_sms_rejects_empty_fields_and_missing_sessdata() {
        let (passport_base, recorded) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![],
            body: r#"{"code":0,"data":{"refresh_token":"rt_only"}}"#.into(),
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
        let sms = SmsAuthService::new(client, store.clone());

        assert!(matches!(
            sms.submit_sms("86", "13800138000", "   ", "ck_1").await,
            Err(BiliError::InvalidArgument(_))
        ));
        assert!(matches!(
            sms.submit_sms("86", "13800138000", "123456", "").await,
            Err(BiliError::InvalidArgument(_))
        ));
        assert_eq!(recorded.lock().unwrap().len(), 0);

        let err = sms
            .submit_sms("86", "13800138000", "123456", "ck_1")
            .await
            .unwrap_err();
        assert!(matches!(err, BiliError::Upstream(_)));
        assert_eq!(store.load().await.unwrap(), None);
        assert_eq!(sms.auth_epoch(), 0);
    }

    #[tokio::test]
    async fn callback_handler_rejects_second_valid_post_with_409_conflict() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let state = "0123456789abcdef0123456789abcdef".to_string();
        let expected_state = Arc::new(state.clone());
        let html = Arc::new("<html></html>".to_string());
        let claimed = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = mpsc::channel::<GeetestResult>(1);

        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let (stream, _) = listener.accept().await.unwrap();
                let expected_state = Arc::clone(&expected_state);
                let html = Arc::clone(&html);
                let claimed = Arc::clone(&claimed);
                let tx = tx.clone();
                handle_connection(stream, &expected_state, &html, &claimed, tx)
                    .await
                    .unwrap();
            }
        });

        let post = |payload: String| {
            format!(
                "POST /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            )
        };

        // Invalid state and incomplete payloads must not claim the callback slot.
        let (status, _, _) = raw_http_request(
            &addr,
            &post(r#"{"state":"wrong","geetest_challenge":"c","geetest_validate":"v","geetest_seccode":"s"}"#.into()),
        )
        .await;
        assert_eq!(status, 403);

        let (status, _, _) = raw_http_request(
            &addr,
            &post(format!(
                r#"{{"state":"{state}","geetest_challenge":"c","geetest_validate":"","geetest_seccode":"s"}}"#
            )),
        )
        .await;
        assert_eq!(status, 400);

        // First valid callback wins with 200 OK.
        let (status, _, _) = raw_http_request(
            &addr,
            &post(format!(
                r#"{{"state":"{state}","geetest_challenge":"ok_c1","geetest_validate":"ok_v1","geetest_seccode":"ok_s1"}}"#
            )),
        )
        .await;
        assert_eq!(status, 200);

        // Second valid callback is strictly rejected with 409 Conflict.
        let (status, _, _) = raw_http_request(
            &addr,
            &post(format!(
                r#"{{"state":"{state}","geetest_challenge":"ok_c2","geetest_validate":"ok_v2","geetest_seccode":"ok_s2"}}"#
            )),
        )
        .await;
        assert_eq!(status, 409);

        server.await.unwrap();
        let winner = rx.try_recv().unwrap();
        assert_eq!(winner.challenge, "ok_c1");
        assert_eq!(winner.validate, "ok_v1");
        assert_eq!(winner.seccode, "ok_s1");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn submit_sms_restores_prior_session_cookies_and_keeps_epoch_on_failure() {
        // 1. store.save failure after server returns new Set-Cookie headers.
        let (save_fail_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![
                ("Set-Cookie", "SESSDATA=new_sess; Path=/; HttpOnly".into()),
                ("Set-Cookie", "bili_jct=new_csrf; Path=/".into()),
                ("Set-Cookie", "DedeUserID=999888; Path=/".into()),
                ("Set-Cookie", "sid=new_sid; Path=/".into()),
            ],
            body: r#"{"code":0,"data":{"refresh_token":"new_rt"}}"#.into(),
        })
        .await;
        let client = Arc::new(
            BiliClient::with_test_passport_endpoint(
                save_fail_base.clone(),
                save_fail_base.clone(),
                save_fail_base,
            )
            .unwrap(),
        );
        client.set_session_cookies([
            ("buvid3", "keep_device"),
            ("SESSDATA", "old_sess"),
            ("bili_jct", "old_csrf"),
            ("DedeUserID", "111222"),
        ]);
        let sms = SmsAuthService::new(client.clone(), Arc::new(FailingSaveStore));
        let initial_epoch = sms.auth_epoch();

        let err = sms
            .submit_sms("86", "13800138000", "123456", "ck_1")
            .await
            .unwrap_err();
        assert!(matches!(err, BiliError::Keyring(_)));
        assert_eq!(client.cookie_value("SESSDATA").as_deref(), Some("old_sess"));
        assert_eq!(client.cookie_value("bili_jct").as_deref(), Some("old_csrf"));
        assert_eq!(client.cookie_value("DedeUserID").as_deref(), Some("111222"));
        assert_eq!(client.cookie_value("sid"), None);
        assert_eq!(client.cookie_value("buvid3").as_deref(), Some("keep_device"));
        assert_eq!(sms.auth_epoch(), initial_epoch);

        // 2. Missing SESSDATA after partial Set-Cookie headers also restores prior session.
        let (missing_sess_base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            headers: vec![
                ("Set-Cookie", "SESSDATA=; Path=/; Max-Age=0".into()),
                ("Set-Cookie", "bili_jct=partial_csrf; Path=/".into()),
                ("Set-Cookie", "sid=partial_sid; Path=/".into()),
            ],
            body: r#"{"code":0,"data":{"refresh_token":"rt_only"}}"#.into(),
        })
        .await;
        let client2 = Arc::new(
            BiliClient::with_test_passport_endpoint(
                missing_sess_base.clone(),
                missing_sess_base.clone(),
                missing_sess_base,
            )
            .unwrap(),
        );
        client2.set_session_cookies([
            ("buvid3", "keep_device_2"),
            ("SESSDATA", "old_sess_2"),
            ("bili_jct", "old_csrf_2"),
            ("DedeUserID", "333444"),
        ]);
        let store2 = Arc::new(MemoryCredentialStore::new());
        let sms2 = SmsAuthService::new(client2.clone(), store2.clone());

        let err2 = sms2
            .submit_sms("86", "13800138000", "123456", "ck_2")
            .await
            .unwrap_err();
        assert!(matches!(err2, BiliError::Upstream(_)));
        assert_eq!(client2.cookie_value("SESSDATA").as_deref(), Some("old_sess_2"));
        assert_eq!(client2.cookie_value("bili_jct").as_deref(), Some("old_csrf_2"));
        assert_eq!(client2.cookie_value("DedeUserID").as_deref(), Some("333444"));
        assert_eq!(client2.cookie_value("sid"), None);
        assert_eq!(client2.cookie_value("buvid3").as_deref(), Some("keep_device_2"));
        assert_eq!(sms2.auth_epoch(), 0);
        assert_eq!(store2.load().await.unwrap(), None);
    }
}

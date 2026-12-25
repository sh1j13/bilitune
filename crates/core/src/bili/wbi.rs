use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use md5::{Digest, Md5};

use crate::error::{BiliError, Result};

/// 64-entry permutation table used to derive the 32-char WBI mixin key.
pub const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, //
    27, 43, 5, 49, 33, 9, 42, 19, 29, 28, 14, 39, 12, 38, 41, 13, //
    37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, //
    22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

/// Conservative local cache duration for daily-rotating WBI keys.
pub const DEFAULT_WBI_TTL: Duration = Duration::from_secs(6 * 60 * 60);

/// Daily-rotating WBI signing keys returned by `GenWebTicket` or `/x/web-interface/nav`.
#[derive(Clone, Debug)]
pub struct WbiKeys {
    pub img_key: String,
    pub sub_key: String,
    pub mixin_key: String,
    pub fetched_at: Instant,
}

impl WbiKeys {
    pub fn new(img_key: impl Into<String>, sub_key: impl Into<String>) -> Result<Self> {
        let img_key = img_key.into();
        let sub_key = sub_key.into();
        let mk = mixin_key(&img_key, &sub_key)?;
        Ok(Self {
            img_key,
            sub_key,
            mixin_key: mk,
            fetched_at: Instant::now(),
        })
    }

    pub fn from_urls(img_url: &str, sub_url: &str) -> Result<Self> {
        let img_key = wbi_key_from_url(img_url)
            .ok_or_else(|| BiliError::Upstream("missing WBI img key in URL".into()))?;
        let sub_key = wbi_key_from_url(sub_url)
            .ok_or_else(|| BiliError::Upstream("missing WBI sub key in URL".into()))?;
        Self::new(img_key, sub_key)
    }

    pub fn is_fresh(&self, ttl: Duration) -> bool {
        self.fetched_at.elapsed() < ttl
    }
}

/// Extract the WBI key (filename without extension) from a URL or bare key string.
pub fn wbi_key_from_url(url: &str) -> Option<String> {
    if url.is_empty() {
        return None;
    }
    let filename = url.rsplit('/').next().unwrap_or(url);
    let key = filename.split('.').next().unwrap_or(filename);
    if key.is_empty() {
        None
    } else {
        Some(key.to_string())
    }
}

/// Permute `img_key + sub_key` using `MIXIN_KEY_ENC_TAB` and take the first 32 characters.
pub fn mixin_key(img_key: &str, sub_key: &str) -> Result<String> {
    let raw: Vec<char> = img_key.chars().chain(sub_key.chars()).collect();
    if raw.len() < MIXIN_KEY_ENC_TAB.len() {
        return Err(BiliError::InvalidArgument(format!(
            "WBI key length {} is shorter than {}",
            raw.len(),
            MIXIN_KEY_ENC_TAB.len()
        )));
    }
    let mixed: String = MIXIN_KEY_ENC_TAB.iter().take(32).map(|&i| raw[i]).collect();
    Ok(mixed)
}

/// Strip reserved characters (`!'()*`) from WBI parameter values prior to URL encoding.
pub fn filter_reserved(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*'))
        .collect()
}

/// Percent-encode a string matching JS `encodeURIComponent` / Dart `Uri.encodeComponent`
/// for WBI signing (spaces encoded as `%20`, uppercase hex).
pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(upper_hex_nibble(byte >> 4));
            out.push(upper_hex_nibble(byte & 0x0f));
        }
    }
    out
}

/// Build a sorted, filtered, URL-encoded query string including `wts` and trailing `w_rid`.
pub fn sign_params(params: &[(&str, &str)], mixin_key: &str, wts: u64) -> String {
    let mut sorted: BTreeMap<&str, String> = BTreeMap::new();
    for &(key, value) in params {
        sorted.insert(key, filter_reserved(value));
    }
    let wts_str = wts.to_string();
    sorted.insert("wts", wts_str);

    let query = sorted
        .into_iter()
        .map(|(k, v)| format!("{}={}", encode_uri_component(k), encode_uri_component(&v)))
        .collect::<Vec<_>>()
        .join("&");

    let mut hasher = Md5::new();
    hasher.update(query.as_bytes());
    hasher.update(mixin_key.as_bytes());
    let w_rid = to_lower_hex(&hasher.finalize());
    format!("{query}&w_rid={w_rid}")
}

pub(crate) fn to_lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(lower_hex_nibble(byte >> 4));
        out.push(lower_hex_nibble(byte & 0x0f));
    }
    out
}

pub(crate) fn to_upper_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(upper_hex_nibble(byte >> 4));
        out.push(upper_hex_nibble(byte & 0x0f));
    }
    out
}

fn lower_hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => unreachable!(),
    }
}

fn upper_hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wbi_mixin_and_sign_matches_bilibili_spec_vector() {
        let img = "7cd084941338484aae1ad9425b84077c";
        let sub = "4932caff0ff746eab6f01bf08b70ac45";
        let mk = mixin_key(img, sub).unwrap();
        assert_eq!(mk, "ea1db124af3c7062474693fa704f4ff8");

        let signed = sign_params(
            &[("foo", "114"), ("bar", "514"), ("zab", "1919810!'()*")],
            &mk,
            1702204169,
        );
        assert!(signed.contains("zab=1919810"));
        assert!(!signed.contains('!'));
        assert!(signed.contains("&w_rid="));
        assert_eq!(
            signed,
            "bar=514&foo=114&wts=1702204169&zab=1919810&w_rid=8f6f2b5b3d485fe1886cec6a0be8c5d4"
        );
    }

    #[test]
    fn mixin_key_rejects_short_inputs() {
        assert!(matches!(
            mixin_key("abc", "def"),
            Err(BiliError::InvalidArgument(_))
        ));
    }

    #[test]
    fn sign_params_encodes_spaces_as_percent_20_and_strips_reserved() {
        let signed = sign_params(&[("q", "hello world!'()*"), ("a", "1")], "mixin", 100);
        assert!(signed.starts_with("a=1&q=hello%20world&wts=100&w_rid="));
        assert!(!signed.contains('+'));
    }

    #[test]
    fn wbi_key_from_url_extracts_stem_or_bare_key() {
        assert_eq!(
            wbi_key_from_url("https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png"),
            Some("7cd084941338484aae1ad9425b84077c".to_string())
        );
        assert_eq!(
            wbi_key_from_url("4932caff0ff746eab6f01bf08b70ac45"),
            Some("4932caff0ff746eab6f01bf08b70ac45".to_string())
        );
        assert_eq!(wbi_key_from_url(""), None);
    }
}

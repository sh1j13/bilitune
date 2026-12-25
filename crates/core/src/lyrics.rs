use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderValue, REFERER, USER_AGENT as HDR_USER_AGENT};
use serde_json::Value;

use crate::bili::client::{BiliClient, USER_AGENT, WEB_BASE};
use crate::bili::wbi::encode_uri_component;
use crate::error::{BiliError, Result};
use crate::models::{LyricLine, LyricWord, LyricsDocument, Track, TrackId};

pub const NETEASE_BASE: &str = "https://music.163.com";
pub const LRCLIB_BASE: &str = "https://lrclib.net";
pub const SOURCE_NETEASE: &str = "网易云音乐";
pub const SOURCE_LRCLIB: &str = "LRCLIB";
pub const SOURCE_BILIBILI_CC: &str = "B站字幕";
pub const FAILURE_COOLDOWN: Duration = Duration::from_secs(180);

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const TRANSLATION_MATCH_TOLERANCE_MS: u64 = 500;
const NETEASE_REFERER: &str = "https://music.163.com/";
const LRCLIB_USER_AGENT: &str = "bilimusic/0.2 (https://github.com/bilimusic)";

const NOISE_KEYWORDS: &[&str] = &[
    "hi-res",
    "无损",
    "音质",
    "4k",
    "8k",
    "1080p",
    "60fps",
    "mv",
    "官方",
    "究极修复",
    "全网最清晰",
    "动态歌词",
    "纯享",
    "翻唱",
    "cover",
    "live",
    "完整版",
    "高音质",
];

const BRACKET_PAIRS: &[(char, char)] = &[('【', '】'), ('[', ']'), ('（', '）'), ('(', ')')];

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

/// Strip Bilibili video noise tags and extract a `(title, artist)` search pair.
///
/// If a book-title bracket (`《...》`) is present, its contents are used as the song title
/// and an adjacent artist segment is extracted when available; otherwise the cleaned title
/// is returned paired with `artist_hint`.
pub fn clean_music_title(raw_title: &str, artist_hint: &str) -> (String, String) {
    let hint = artist_hint.trim();
    let stripped = strip_noise_brackets(raw_title);

    if let Some((title, before, after)) = extract_book_title(&stripped) {
        let artist = extract_artist_candidate(after)
            .or_else(|| extract_before_artist(before))
            .unwrap_or_else(|| hint.to_string());
        return (title, artist);
    }

    let cleaned = normalize_title_segment(&stripped);
    let title = if cleaned.is_empty() {
        raw_title.trim().to_string()
    } else {
        cleaned
    };
    (title, hint.to_string())
}

/// Parse standard LRC text into timestamp-sorted [`LyricLine`] entries.
///
/// Supports `[mm:ss.xx]`, `[mm:ss.xxx]`, multi-timestamp prefixes, ignores metadata tags
/// such as `[ti:...]`, `[ar:...]`, and `[by:...]`, and drops blank lyric lines.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let lrc = lrc.strip_prefix('\u{feff}').unwrap_or(lrc);
    let mut lines = Vec::new();

    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut timestamps = Vec::new();

        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close_idx) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close_idx];
            if let Some(time_ms) = parse_lrc_timestamp(tag) {
                timestamps.push(time_ms);
                rest = &after_open[close_idx + 1..];
            } else {
                break;
            }
        }

        if timestamps.is_empty() {
            continue;
        }
        let text = rest.trim();
        if text.is_empty() {
            continue;
        }
        for time_ms in timestamps {
            lines.push(LyricLine {
                time_ms,
                text: text.to_string(),
                translation: None,
                words: Vec::new(),
            });
        }
    }

    lines.sort_by_key(|line| line.time_ms);
    lines
}

/// Merge translation LRC lines into `base`, matching exact timestamps first and then
/// globally nearest unmatched pairs within `±500ms`.
pub fn merge_translations(mut base: Vec<LyricLine>, trans_lrc: &str) -> Vec<LyricLine> {
    let trans_lines = parse_lrc(trans_lrc);
    if base.is_empty() || trans_lines.is_empty() {
        return base;
    }

    let mut base_used: Vec<bool> = base.iter().map(|line| line.translation.is_some()).collect();
    let mut trans_used = vec![false; trans_lines.len()];

    // Pass 1: exact timestamp matches take priority over nearby offsets.
    for (bi, base_line) in base.iter_mut().enumerate() {
        if base_used[bi] {
            continue;
        }
        if let Some((ti, trans_line)) = trans_lines
            .iter()
            .enumerate()
            .find(|(ti, t)| !trans_used[*ti] && t.time_ms == base_line.time_ms)
        {
            base_line.translation = Some(trans_line.text.clone());
            base_used[bi] = true;
            trans_used[ti] = true;
        }
    }

    // Pass 2: globally nearest remaining pairs within ±500ms.
    let mut candidates = Vec::new();
    for (bi, base_line) in base.iter().enumerate() {
        if base_used[bi] {
            continue;
        }
        for (ti, trans_line) in trans_lines.iter().enumerate() {
            if trans_used[ti] {
                continue;
            }
            let diff = base_line.time_ms.abs_diff(trans_line.time_ms);
            if diff <= TRANSLATION_MATCH_TOLERANCE_MS {
                candidates.push((diff, bi, ti));
            }
        }
    }
    candidates.sort_unstable();

    for (_, bi, ti) in candidates {
        if !base_used[bi] && !trans_used[ti] {
            base[bi].translation = Some(trans_lines[ti].text.clone());
            base_used[bi] = true;
            trans_used[ti] = true;
        }
    }

    base
}

/// Parse NetEase YRC word-level karaoke lyrics (`[line_start,line_dur](word_start,word_dur,0)字...`).
pub fn parse_yrc(yrc: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw_line in yrc.lines() {
        let trimmed = raw_line.trim();
        if !trimmed.starts_with('[') {
            continue;
        }
        let Some(close_bracket) = trimmed.find(']') else {
            continue;
        };
        let header = &trimmed[1..close_bracket];
        let mut header_parts = header.split(',');
        let Some(line_start_ms) = header_parts.next().and_then(|s| s.trim().parse::<u64>().ok())
        else {
            continue;
        };
        if header_parts
            .next()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .is_none()
        {
            continue;
        }

        let body = &trimmed[close_bracket + 1..];
        let mut words = Vec::new();
        let mut full_text = String::new();
        let mut rest = body;

        while let Some(open_paren) = rest.find('(') {
            let after_open = &rest[open_paren + 1..];
            let Some(close_paren) = after_open.find(')') else {
                break;
            };
            let meta = &after_open[..close_paren];
            let mut meta_parts = meta.split(',');
            let start_ms = meta_parts.next().and_then(|s| s.trim().parse::<u64>().ok());
            let duration_ms = meta_parts.next().and_then(|s| s.trim().parse::<u64>().ok());
            let after_close = &after_open[close_paren + 1..];
            let next_open = after_close.find('(').unwrap_or(after_close.len());
            let token = &after_close[..next_open];
            if let (Some(start_ms), Some(duration_ms)) = (start_ms, duration_ms) {
                if !token.is_empty() {
                    full_text.push_str(token);
                    words.push(LyricWord {
                        start_ms,
                        duration_ms,
                        text: token.to_string(),
                    });
                }
            }
            rest = &after_close[next_open..];
        }

        let text = full_text.trim().to_string();
        if text.is_empty() || words.is_empty() {
            continue;
        }
        lines.push(LyricLine {
            time_ms: line_start_ms,
            text,
            translation: None,
            words,
        });
    }
    lines.sort_by_key(|line| line.time_ms);
    lines
}

/// Return the index of the active lyric line for `position_ms` adjusted by `offset_ms`.
pub fn active_lyric_index(lines: &[LyricLine], position_ms: u64, offset_ms: i64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let effective_pos = ((position_ms as i128) + (offset_ms as i128)).clamp(0, u64::MAX as i128) as u64;
    lines.iter().rposition(|line| line.time_ms <= effective_pos)
}

/// Compute how many characters of `lines[active_idx]` should be highlighted in karaoke mode
/// at `position_ms` (adjusted by `offset_ms`).
///
/// Uses exact word-level timestamps (`LyricLine::words`) when available (e.g. NetEase YRC),
/// and falls back to smooth line-duration character interpolation for standard LRC/subtitles.
pub fn karaoke_lit_char_count(
    lines: &[LyricLine],
    active_idx: usize,
    position_ms: u64,
    offset_ms: i64,
    track_duration_ms: u64,
) -> usize {
    let Some(line) = lines.get(active_idx) else {
        return 0;
    };
    let total_chars = line.text.chars().count();
    if total_chars == 0 {
        return 0;
    }
    let eff_pos = ((position_ms as i128) + (offset_ms as i128)).clamp(0, u64::MAX as i128) as u64;

    if !line.words.is_empty() {
        let mut lit = 0usize;
        for word in &line.words {
            let word_chars = word.text.chars().count();
            if eff_pos < word.start_ms {
                break;
            }
            let word_end = word.start_ms.saturating_add(word.duration_ms);
            if word.duration_ms == 0 || eff_pos >= word_end {
                lit = lit.saturating_add(word_chars);
            } else {
                let elapsed = eff_pos.saturating_sub(word.start_ms);
                let frac = (elapsed as f64) / (word.duration_ms as f64);
                let partial = (frac * word_chars as f64).ceil() as usize;
                lit = lit.saturating_add(partial.clamp(1, word_chars));
                break;
            }
        }
        return lit.min(total_chars);
    }

    let line_start = line.time_ms;
    if eff_pos < line_start {
        return 0;
    }
    let next_start = lines
        .get(active_idx + 1)
        .map(|l| l.time_ms)
        .filter(|&t| t > line_start)
        .unwrap_or_else(|| {
            if track_duration_ms > line_start {
                track_duration_ms
            } else {
                line_start.saturating_add(5_000)
            }
        });
    let raw_span = next_start.saturating_sub(line_start).clamp(800, 10_000);
    let active_span = ((raw_span as f64) * 0.92).max(500.0);
    let progress = ((eff_pos.saturating_sub(line_start)) as f64 / active_span).clamp(0.0, 1.0);
    let lit = (progress * total_chars as f64).ceil() as usize;
    lit.clamp(1, total_chars)
}

/// 3-source lyrics resolver (`NetEase Cloud Music` → `LRCLIB` → `Bilibili CC/AI subtitles`)
/// with atomic disk caching and an in-memory failure cooldown.
pub struct LyricsService {
    bili: Arc<BiliClient>,
    cache_dir: PathBuf,
    http: reqwest::Client,
    netease_base: String,
    lrclib_base: String,
    cooldown: Duration,
    failures: Mutex<HashMap<(String, String), Instant>>,
}

impl LyricsService {
    pub fn new(bili: Arc<BiliClient>, cache_dir: PathBuf) -> Result<Self> {
        Self::build(
            bili,
            cache_dir,
            NETEASE_BASE.to_string(),
            LRCLIB_BASE.to_string(),
            FAILURE_COOLDOWN,
            false,
        )
    }

    #[cfg(test)]
    pub fn with_test_endpoints(
        bili: Arc<BiliClient>,
        cache_dir: PathBuf,
        netease_base: String,
        lrclib_base: String,
        cooldown: Duration,
    ) -> Result<Self> {
        Self::build(bili, cache_dir, netease_base, lrclib_base, cooldown, true)
    }

    fn build(
        bili: Arc<BiliClient>,
        cache_dir: PathBuf,
        netease_base: String,
        lrclib_base: String,
        cooldown: Duration,
        no_proxy: bool,
    ) -> Result<Self> {
        let mut builder = reqwest::Client::builder().timeout(HTTP_TIMEOUT);
        if no_proxy {
            builder = builder.no_proxy();
        }
        let http = builder.build().map_err(|err| {
            BiliError::Network(format!(
                "failed to build lyrics HTTP client: {}",
                err.without_url()
            ))
        })?;
        Ok(Self {
            bili,
            cache_dir,
            http,
            netease_base: netease_base.trim_end_matches('/').to_string(),
            lrclib_base: lrclib_base.trim_end_matches('/').to_string(),
            cooldown,
            failures: Mutex::new(HashMap::new()),
        })
    }

    /// Resolve lyrics for `track`, applying `offset_ms` to the returned document.
    pub async fn get_lyrics(
        &self,
        track: &Track,
        offset_ms: i64,
    ) -> Result<Option<LyricsDocument>> {
        if let Some(mut cached) = self.read_cache(&track.id) {
            cached.offset_ms = offset_ms;
            return Ok(Some(cached));
        }

        let cooldown_key = (track.id.bvid.clone(), track.id.cid.clone());
        if self.is_in_cooldown(&cooldown_key) {
            return Ok(None);
        }

        let (clean_title, clean_artist) = clean_music_title(&track.title, &track.artist.name);

        let found = if let Some(doc) = self.fetch_netease(&clean_title, &clean_artist).await {
            Some(doc)
        } else if let Some(doc) = self.fetch_lrclib(&clean_title, &clean_artist).await {
            Some(doc)
        } else {
            self.fetch_bilibili_cc(&track.id.bvid, &track.id.cid).await
        };

        if let Some(mut doc) = found {
            self.clear_cooldown(&cooldown_key);
            doc.offset_ms = 0;
            let _ = self.save_cache(&track.id, &doc);
            doc.offset_ms = offset_ms;
            return Ok(Some(doc));
        }

        self.record_failure(cooldown_key);
        Ok(None)
    }

    fn cache_path(&self, id: &TrackId) -> PathBuf {
        let bvid = sanitize_key_component(&id.bvid);
        let cid = sanitize_key_component(&id.cid);
        self.cache_dir.join(format!("{bvid}_{cid}.json"))
    }

    fn read_cache(&self, id: &TrackId) -> Option<LyricsDocument> {
        let path = self.cache_path(id);
        let raw = fs::read_to_string(path).ok()?;
        let doc: LyricsDocument = serde_json::from_str(&raw).ok()?;
        (!doc.lines.is_empty()).then_some(doc)
    }

    fn save_cache(&self, id: &TrackId, doc: &LyricsDocument) -> Result<()> {
        fs::create_dir_all(&self.cache_dir)?;
        let target = self.cache_path(id);
        let payload = serde_json::to_vec(doc)
            .map_err(|err| BiliError::Internal(format!("failed to serialize lyrics cache: {err}")))?;
        write_atomic(&self.cache_dir, &target, &payload)
    }

    fn is_in_cooldown(&self, key: &(String, String)) -> bool {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&failed_at) = failures.get(key) {
            if failed_at.elapsed() < self.cooldown {
                return true;
            }
            failures.remove(key);
        }
        false
    }

    fn record_failure(&self, key: (String, String)) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.insert(key, Instant::now());
    }

    fn clear_cooldown(&self, key: &(String, String)) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.remove(key);
    }

    async fn fetch_netease(&self, title: &str, artist: &str) -> Option<LyricsDocument> {
        let query = build_search_query(title, artist);
        if query.is_empty() {
            return None;
        }
        let search_url = format!(
            "{}/api/search/get/web?s={}&type=1&limit=5",
            self.netease_base,
            encode_uri_component(&query)
        );
        let search_json = self.get_json(&search_url, netease_headers()).await?;
        let song_id = pick_netease_song_id(&search_json, title, artist)?;

        let lyric_url = format!(
            "{}/api/song/lyric?id={}&lv=1&tv=1&yv=1",
            self.netease_base,
            encode_uri_component(&song_id)
        );
        let lyric_json = self.get_json(&lyric_url, netease_headers()).await?;
        let yrc_lines = lyric_json
            .pointer("/yrc/lyric")
            .and_then(Value::as_str)
            .map(parse_yrc)
            .unwrap_or_default();
        let mut lines = if !yrc_lines.is_empty() {
            yrc_lines
        } else {
            let raw_lrc = lyric_json.pointer("/lrc/lyric").and_then(Value::as_str)?;
            parse_lrc(raw_lrc)
        };
        if lines.is_empty() {
            return None;
        }
        if let Some(trans_lrc) = lyric_json.pointer("/tlyric/lyric").and_then(Value::as_str) {
            if !trans_lrc.trim().is_empty() {
                lines = merge_translations(lines, trans_lrc);
            }
        }
        Some(LyricsDocument {
            source: SOURCE_NETEASE.to_string(),
            lines,
            offset_ms: 0,
        })
    }

    async fn fetch_lrclib(&self, title: &str, artist: &str) -> Option<LyricsDocument> {
        let query = build_search_query(title, artist);
        if query.is_empty() {
            return None;
        }
        let url = format!(
            "{}/api/search?q={}",
            self.lrclib_base,
            encode_uri_component(&query)
        );
        let json = self.get_json(&url, lrclib_headers()).await?;
        let lines = pick_lrclib_lines(&json, title, artist)?;
        Some(LyricsDocument {
            source: SOURCE_LRCLIB.to_string(),
            lines,
            offset_ms: 0,
        })
    }

    async fn fetch_bilibili_cc(&self, bvid: &str, cid: &str) -> Option<LyricsDocument> {
        let payload = self
            .bili
            .get_json("/x/player/v2", &[("bvid", bvid), ("cid", cid)], false)
            .await
            .ok()?;
        let data = BiliClient::extract_data(payload).ok()?;
        let subtitles = data.pointer("/subtitle/subtitles").and_then(Value::as_array)?;
        let sub_url = select_bilibili_subtitle_url(subtitles)?;
        let sub_json = self.get_json(&sub_url, bili_subtitle_headers()).await?;
        let body = sub_json.get("body").and_then(Value::as_array)?;

        let mut lines = Vec::with_capacity(body.len());
        for entry in body {
            let Some(from_secs) = entry.get("from").and_then(Value::as_f64) else {
                continue;
            };
            if !from_secs.is_finite() || from_secs < 0.0 {
                continue;
            }
            let Some(content) = entry.get("content").and_then(Value::as_str) else {
                continue;
            };
            let text = content.trim();
            if text.is_empty() {
                continue;
            }
            let time_ms = (from_secs * 1000.0).round().max(0.0) as u64;
            lines.push(LyricLine {
                time_ms,
                text: text.to_string(),
                translation: None,
                words: Vec::new(),
            });
        }
        if lines.is_empty() {
            return None;
        }
        lines.sort_by_key(|line| line.time_ms);
        Some(LyricsDocument {
            source: SOURCE_BILIBILI_CC.to_string(),
            lines,
            offset_ms: 0,
        })
    }

    async fn get_json(&self, url: &str, headers: HeaderMap) -> Option<Value> {
        let response = self.http.get(url).headers(headers).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let bytes = response.bytes().await.ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

fn strip_noise_brackets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut i = 0;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if let Some(&(_, close)) = BRACKET_PAIRS.iter().find(|&&(open, _)| open == ch) {
            if let Some(end_idx) = find_matching_bracket(&chars, i, ch, close) {
                let inner_start = byte_idx + ch.len_utf8();
                let inner_end = chars[end_idx].0;
                let inner = &input[inner_start..inner_end];
                if !inner.contains('《') && contains_noise_keyword(inner) {
                    i = end_idx + 1;
                    continue;
                }
            }
        }
        out.push(ch);
        i += 1;
    }

    out
}

fn find_matching_bracket(
    chars: &[(usize, char)],
    start: usize,
    open: char,
    close: char,
) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, &(_, ch)) in chars.iter().enumerate().skip(start) {
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn contains_noise_keyword(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    NOISE_KEYWORDS.iter().any(|kw| {
        if kw.is_ascii() {
            contains_ascii_word(&lower, kw)
        } else {
            lower.contains(kw)
        }
    })
}

fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut offset = 0;
    while let Some(rel_idx) = haystack[offset..].find(needle) {
        let start = offset + rel_idx;
        let end = start + needle.len();
        let prev_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let next_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if prev_ok && next_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn extract_book_title(text: &str) -> Option<(String, &str, &str)> {
    let open = text.find('《')?;
    let after_open = open + '《'.len_utf8();
    let rel_close = text[after_open..].find('》')?;
    let close = after_open + rel_close;
    let title = text[after_open..close].trim();
    if title.is_empty() {
        return None;
    }
    let before = &text[..open];
    let after = &text[close + '》'.len_utf8()..];
    Some((title.to_string(), before, after))
}

fn is_separator_char(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '-' | '—' | '–' | '·' | '/' | '|' | ':' | '：' | '_')
}

fn is_artist_delimiter(ch: char) -> bool {
    matches!(
        ch,
        '-' | '—'
            | '–'
            | '/'
            | '|'
            | '“'
            | '”'
            | '"'
            | '‘'
            | '’'
            | '【'
            | '['
            | '（'
            | '('
            | ','
            | '，'
            | '!'
            | '！'
            | '?'
            | '？'
            | '。'
    )
}

fn extract_artist_candidate(after: &str) -> Option<String> {
    let trimmed = after.trim_start_matches(is_separator_char);
    let end = trimmed.find(is_artist_delimiter).unwrap_or(trimmed.len());
    let candidate = trimmed[..end].trim_matches(is_separator_char).trim();
    (!candidate.is_empty()).then(|| candidate.to_string())
}

fn extract_before_artist(before: &str) -> Option<String> {
    let candidate = before.trim_matches(is_separator_char);
    (!candidate.is_empty()).then(|| candidate.to_string())
}

fn normalize_title_segment(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_matches(is_separator_char).trim().to_string()
}

fn parse_lrc_timestamp(tag: &str) -> Option<u64> {
    let (min_str, sec_part) = tag.split_once(':')?;
    if min_str.is_empty() || !min_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let minutes: u64 = min_str.parse().ok()?;

    let (sec_str, frac_ms) = if let Some((s, frac)) = sec_part.split_once('.') {
        (s, parse_fraction_ms(frac)?)
    } else {
        (sec_part, 0)
    };
    if sec_str.is_empty() || !sec_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds: u64 = sec_str.parse().ok()?;
    if seconds >= 60 {
        return None;
    }

    minutes
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(frac_ms)
}

fn parse_fraction_ms(frac: &str) -> Option<u64> {
    if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let bytes = frac.as_bytes();
    let ms = match bytes.len() {
        1 => u64::from(bytes[0] - b'0') * 100,
        2 => u64::from(bytes[0] - b'0') * 100 + u64::from(bytes[1] - b'0') * 10,
        _ => {
            u64::from(bytes[0] - b'0') * 100
                + u64::from(bytes[1] - b'0') * 10
                + u64::from(bytes[2] - b'0')
        }
    };
    Some(ms)
}

fn build_search_query(title: &str, artist: &str) -> String {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() {
        artist.to_string()
    } else if artist.is_empty() {
        title.to_string()
    } else {
        format!("{title} {artist}")
    }
}

fn pick_netease_song_id(json: &Value, title: &str, artist: &str) -> Option<String> {
    let songs = json.pointer("/result/songs")?.as_array()?;
    let title_lower = title.trim().to_ascii_lowercase();
    let artist_lower = artist.trim().to_ascii_lowercase();

    let mut best: Option<(u8, String)> = None;
    for song in songs.iter().take(5) {
        let Some(id) = song.get("id").and_then(json_id_to_string) else {
            continue;
        };
        let song_name = song.get("name").and_then(Value::as_str).unwrap_or("");
        let mut score = match_score(song_name, &title_lower, 4, 2);

        let artist_arrays = [
            song.get("artists").and_then(Value::as_array),
            song.get("ar").and_then(Value::as_array),
        ];
        if !artist_lower.is_empty() {
            let mut best_artist = 0u8;
            for arr in artist_arrays.into_iter().flatten() {
                for a in arr {
                    if let Some(name) = a.get("name").and_then(Value::as_str) {
                        best_artist = best_artist.max(match_score(name, &artist_lower, 3, 1));
                    }
                }
            }
            score += best_artist;
        }

        if !title_lower.is_empty() && score == 0 {
            continue;
        }

        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, id));
        }
    }
    best.map(|(_, id)| id)
}

fn pick_lrclib_lines(json: &Value, title: &str, artist: &str) -> Option<Vec<LyricLine>> {
    let items = json.as_array()?;
    let title_lower = title.trim().to_ascii_lowercase();
    let artist_lower = artist.trim().to_ascii_lowercase();

    let mut best: Option<(u8, Vec<LyricLine>)> = None;
    for item in items {
        let Some(synced) = item.get("syncedLyrics").and_then(Value::as_str) else {
            continue;
        };
        let lines = parse_lrc(synced);
        if lines.is_empty() {
            continue;
        }
        let track_name = item.get("trackName").and_then(Value::as_str).unwrap_or("");
        let artist_name = item.get("artistName").and_then(Value::as_str).unwrap_or("");
        let score = match_score(track_name, &title_lower, 4, 2)
            + match_score(artist_name, &artist_lower, 3, 1);

        if !title_lower.is_empty() && score == 0 {
            continue;
        }

        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, lines));
        }
    }
    best.map(|(_, lines)| lines)
}

fn match_score(candidate: &str, query_lower: &str, exact_pts: u8, contains_pts: u8) -> u8 {
    if query_lower.is_empty() {
        return 0;
    }
    let cand_lower = candidate.trim().to_ascii_lowercase();
    if cand_lower.is_empty() {
        return 0;
    }
    if cand_lower == query_lower {
        exact_pts
    } else if cand_lower.contains(query_lower) || query_lower.contains(&cand_lower) {
        contains_pts
    } else {
        0
    }
}

fn json_id_to_string(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

fn subtitle_lang_priority(lan: &str) -> u8 {
    let lower = lan.trim().to_ascii_lowercase();
    if lower == "zh-cn" {
        0
    } else if lower == "zh-hans" {
        1
    } else if lower == "ai-zh" {
        2
    } else if lower.starts_with("zh") {
        3
    } else {
        4
    }
}

fn select_bilibili_subtitle_url(subtitles: &[Value]) -> Option<String> {
    subtitles
        .iter()
        .filter_map(|entry| {
            let raw_url = entry.get("subtitle_url").and_then(Value::as_str)?;
            let normalized = normalize_subtitle_url(raw_url)?;
            let lan = entry.get("lan").and_then(Value::as_str).unwrap_or("");
            Some((subtitle_lang_priority(lan), normalized))
        })
        .min_by_key(|(priority, _)| *priority)
        .map(|(_, url)| url)
}

fn normalize_subtitle_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with("//") {
        Some(format!("https:{trimmed}"))
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn sanitize_key_component(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "unknown".to_string()
    } else {
        sanitized
    }
}

fn netease_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(HDR_USER_AGENT, HeaderValue::from_static(USER_AGENT));
    headers.insert(REFERER, HeaderValue::from_static(NETEASE_REFERER));
    headers
}

fn lrclib_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(HDR_USER_AGENT, HeaderValue::from_static(LRCLIB_USER_AGENT));
    headers
}

fn bili_subtitle_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(HDR_USER_AGENT, HeaderValue::from_static(USER_AGENT));
    let referer = format!("{WEB_BASE}/");
    if let Ok(value) = HeaderValue::from_str(&referer) {
        headers.insert(REFERER, value);
    }
    headers
}

fn write_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("lyrics");
    let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".{stem}.{}.{seq}.tmp", std::process::id()));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;

    let write_res = file.write_all(bytes).and_then(|()| file.flush());
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(BiliError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(BiliError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::models::{Artist, TrackId};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "bilimusic-lyrics-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn sample_track(bvid: &str, cid: &str, title: &str, artist: &str) -> Track {
        Track {
            id: TrackId::new(bvid, cid),
            title: title.to_string(),
            artist: Artist {
                id: Some("100".to_string()),
                name: artist.to_string(),
            },
            duration_secs: 240,
            cover_url: "https://i0.hdslb.com/bfs/archive/test.jpg".to_string(),
            page_count: 1,
            part_title: None,
        }
    }

    type RouteHandler = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;

    async fn spawn_mock_server(handler: RouteHandler) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                let hits = Arc::clone(&hits_clone);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path_and_query = first_line.split_whitespace().nth(1).unwrap_or("/");
                    hits.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = handler(path_and_query);
                    let reason = match status {
                        200 => "OK",
                        404 => "Not Found",
                        500 => "Internal Server Error",
                        _ => "Response",
                    };
                    let header = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                });
            }
        });

        (format!("http://{addr}"), hits)
    }

    #[test]
    fn clean_music_title_strips_noise_and_extracts_book_title_and_artist() {
        assert_eq!(
            clean_music_title(
                "【Hi-Res·无损音质】《东风破》-周杰伦-“谁在用琵琶弹奏”",
                "音乐搬运工"
            ),
            ("东风破".to_string(), "周杰伦".to_string())
        );
        assert_eq!(
            clean_music_title("【4K 60FPS】【官方MV】周杰伦《晴天》", "UP主"),
            ("晴天".to_string(), "周杰伦".to_string())
        );
        assert_eq!(
            clean_music_title("【究极修复】《起风了》（动态歌词版）", "买辣椒也用券"),
            ("起风了".to_string(), "买辣椒也用券".to_string())
        );
        assert_eq!(
            clean_music_title("稻香 [Hi-Res] （纯享完整版） [Live]", "周杰伦"),
            ("稻香".to_string(), "周杰伦".to_string())
        );
        assert_eq!(
            clean_music_title("【8K/1080P】Song Name (Cover) 高音质", "歌手甲"),
            ("Song Name 高音质".to_string(), "歌手甲".to_string())
        );
        assert_eq!(
            clean_music_title("《夜曲》- “为你弹奏肖邦的夜曲”", "周杰伦"),
            ("夜曲".to_string(), "周杰伦".to_string())
        );
        assert_eq!(
            clean_music_title("【全网最清晰】《青花瓷》- 周杰伦（翻唱）", "翻唱者"),
            ("青花瓷".to_string(), "周杰伦".to_string())
        );
        assert_eq!(
            clean_music_title("Ordinary (Acoustic)", "Someone"),
            ("Ordinary (Acoustic)".to_string(), "Someone".to_string())
        );
        assert_eq!(
            clean_music_title("Stay (Alive)", "Singer"),
            ("Stay (Alive)".to_string(), "Singer".to_string())
        );
        assert_eq!(
            clean_music_title("World (Discover)", "Band"),
            ("World (Discover)".to_string(), "Band".to_string())
        );
    }

    #[test]
    fn parse_lrc_handles_multi_timestamps_metadata_empty_lines_and_sorting() {
        let lrc = "\u{feff}[ti:东风破]\r\n\
                   [ar:周杰伦]\r\n\
                   [by:test]\r\n\
                   [01:05.500]Late line\r\n\
                   [00:12.00][00:45.25]Chorus\r\n\
                   [00:20.00]   \r\n\
                   [00:05.5]Early line\r\n";

        let parsed = parse_lrc(lrc);
        assert_eq!(
            parsed,
            vec![
                LyricLine {
                    time_ms: 5_500,
                    text: "Early line".to_string(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 12_000,
                    text: "Chorus".to_string(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 45_250,
                    text: "Chorus".to_string(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 65_500,
                    text: "Late line".to_string(),
                    translation: None,
                    words: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn merge_translations_prefers_exact_match_then_nearest_within_500ms() {
        let base = vec![
            LyricLine {
                time_ms: 1_000,
                text: "First".to_string(),
                translation: None,
                words: Vec::new(),
            },
            LyricLine {
                time_ms: 1_300,
                text: "Second".to_string(),
                translation: None,
                words: Vec::new(),
            },
            LyricLine {
                time_ms: 5_000,
                text: "Third".to_string(),
                translation: None,
                words: Vec::new(),
            },
            LyricLine {
                time_ms: 10_000,
                text: "Fourth".to_string(),
                translation: None,
                words: Vec::new(),
            },
        ];

        let trans = "[00:01.30]精确第二句\n\
                     [00:01.40]第一句偏移\n\
                     [00:05.50]边界第三句\n\
                     [00:10.501]超界第四句\n";

        let merged = merge_translations(base, trans);
        assert_eq!(merged[0].translation.as_deref(), Some("第一句偏移"));
        assert_eq!(merged[1].translation.as_deref(), Some("精确第二句"));
        assert_eq!(merged[2].translation.as_deref(), Some("边界第三句"));
        assert_eq!(merged[3].translation, None);
    }

    #[test]
    fn active_lyric_index_respects_positive_and_negative_offsets() {
        let lines = vec![
            LyricLine {
                time_ms: 1_000,
                text: "A".to_string(),
                translation: None,
                words: Vec::new(),
            },
            LyricLine {
                time_ms: 3_000,
                text: "B".to_string(),
                translation: None,
                words: Vec::new(),
            },
            LyricLine {
                time_ms: 6_000,
                text: "C".to_string(),
                translation: None,
                words: Vec::new(),
            },
        ];

        assert_eq!(active_lyric_index(&[], 5_000, 0), None);
        assert_eq!(active_lyric_index(&lines, 999, 0), None);
        assert_eq!(active_lyric_index(&lines, 1_000, 0), Some(0));
        assert_eq!(active_lyric_index(&lines, 3_500, 0), Some(1));
        assert_eq!(active_lyric_index(&lines, 2_500, 600), Some(1));
        assert_eq!(active_lyric_index(&lines, 3_200, -500), Some(0));
        assert_eq!(active_lyric_index(&lines, 500, -2_000), None);
        assert_eq!(active_lyric_index(&lines, 9_000, 0), Some(2));
    }

    #[test]
    fn parse_yrc_and_karaoke_lit_char_count_support_word_timestamps_and_lrc_fallback() {
        let yrc = "[1000,2000](1000,400,0)夜(1400,400,0)に(1800,600,0)駆ける\n\
                   [4000,2000](4000,500,0)明日(4500,500,0)へ\n";
        let lines = parse_yrc(yrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "夜に駆ける");
        assert_eq!(lines[0].words.len(), 3);
        assert_eq!(karaoke_lit_char_count(&lines, 0, 1_100, 0, 10_000), 1);
        assert_eq!(karaoke_lit_char_count(&lines, 0, 1_500, 0, 10_000), 2);
        assert_eq!(karaoke_lit_char_count(&lines, 0, 2_500, 0, 10_000), 5);

        // Fallback smooth interpolation for standard LRC without word timestamps.
        let lrc = parse_lrc("[00:10.00]好想爱这个世界啊\n[00:14.00]下一句\n");
        let early = karaoke_lit_char_count(&lrc, 0, 10_500, 0, 200_000);
        let mid = karaoke_lit_char_count(&lrc, 0, 12_000, 0, 200_000);
        let late = karaoke_lit_char_count(&lrc, 0, 13_900, 0, 200_000);
        assert!(early >= 1 && early < mid && mid < late && late == 8);
    }

    #[test]
    fn cache_key_sanitization_and_subtitle_url_normalization() {
        assert_eq!(sanitize_key_component("BV1xx/411..c"), "BV1xx_411__c");
        assert_eq!(sanitize_key_component(""), "unknown");
        assert_eq!(
            normalize_subtitle_url("//aisubtitle.hdslb.com/bfs/ai_subtitle/a.json").as_deref(),
            Some("https://aisubtitle.hdslb.com/bfs/ai_subtitle/a.json")
        );
        assert_eq!(
            normalize_subtitle_url("http://127.0.0.1:8080/sub.json").as_deref(),
            Some("http://127.0.0.1:8080/sub.json")
        );
        assert_eq!(normalize_subtitle_url("ftp://example.com/sub.json"), None);
    }

    #[tokio::test]
    async fn netease_source_returns_merged_translations_and_caches_on_disk() {
        let cache_dir = unique_temp_dir("netease");
        let (netease_base, netease_hits) = spawn_mock_server(Arc::new(|path| {
            if path.starts_with("/api/search/get/web") {
                (
                    200,
                    r#"{"code":200,"result":{"songs":[{"id":12345,"name":"东风破","artists":[{"name":"周杰伦"}]}]}}"#
                        .to_string(),
                )
            } else if path.starts_with("/api/song/lyric") && path.contains("id=12345") {
                (
                    200,
                    serde_json::json!({
                        "code": 200,
                        "lrc": { "lyric": "[00:01.00]Hello\n[00:04.00]World\n" },
                        "tlyric": { "lyric": "[00:01.20]你好\n[00:04.00]世界\n" }
                    })
                    .to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        }))
        .await;
        let (lrclib_base, lrclib_hits) =
            spawn_mock_server(Arc::new(|_| (500, "{}".to_string()))).await;
        let (bili_base, bili_hits) =
            spawn_mock_server(Arc::new(|_| (500, "{}".to_string()))).await;

        let bili = Arc::new(BiliClient::with_test_endpoints(bili_base.clone(), bili_base).unwrap());
        let service = LyricsService::with_test_endpoints(
            bili,
            cache_dir.clone(),
            netease_base,
            lrclib_base,
            FAILURE_COOLDOWN,
        )
        .unwrap();

        let track = sample_track(
            "BV1xx411c7mD",
            "111",
            "【Hi-Res·无损音质】《东风破》-周杰伦-“谁在用琵琶弹奏”",
            "搬运工",
        );

        let doc = service.get_lyrics(&track, 250).await.unwrap().unwrap();
        assert_eq!(doc.source, "网易云音乐");
        assert_eq!(doc.offset_ms, 250);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("你好"));
        assert_eq!(doc.lines[1].translation.as_deref(), Some("世界"));
        assert_eq!(netease_hits.load(Ordering::SeqCst), 2);
        assert_eq!(lrclib_hits.load(Ordering::SeqCst), 0);
        assert_eq!(bili_hits.load(Ordering::SeqCst), 0);

        // Cache hit should not hit network and should apply caller's offset_ms.
        let cached = service.get_lyrics(&track, -300).await.unwrap().unwrap();
        assert_eq!(cached.source, "网易云音乐");
        assert_eq!(cached.offset_ms, -300);
        assert_eq!(cached.lines, doc.lines);
        assert_eq!(netease_hits.load(Ordering::SeqCst), 2);

        let cached_file = cache_dir.join("BV1xx411c7mD_111.json");
        assert!(cached_file.is_file());
        let leftovers: Vec<_> = fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("tmp"))
            .collect();
        assert!(leftovers.is_empty());

        let _ = fs::remove_dir_all(&cache_dir);
    }

    #[tokio::test]
    async fn corrupted_cache_file_falls_through_to_network_and_overwrites() {
        let cache_dir = unique_temp_dir("corrupt");
        fs::create_dir_all(&cache_dir).unwrap();
        let cached_file = cache_dir.join("BV1badcache_999.json");
        fs::write(&cached_file, "{not valid json").unwrap();

        let (netease_base, netease_hits) = spawn_mock_server(Arc::new(|path| {
            if path.starts_with("/api/search/get/web") {
                (
                    200,
                    r#"{"code":200,"result":{"songs":[{"id":77,"name":"Recover","artists":[{"name":"Artist"}]}]}}"#
                        .to_string(),
                )
            } else if path.starts_with("/api/song/lyric") {
                (
                    200,
                    r#"{"code":200,"lrc":{"lyric":"[00:01.00]Recovered\n"}}"#.to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        }))
        .await;
        let (lrclib_base, _) = spawn_mock_server(Arc::new(|_| (404, "[]".to_string()))).await;
        let (bili_base, _) = spawn_mock_server(Arc::new(|_| (500, "{}".to_string()))).await;

        let bili = Arc::new(BiliClient::with_test_endpoints(bili_base.clone(), bili_base).unwrap());
        let service = LyricsService::with_test_endpoints(
            bili,
            cache_dir.clone(),
            netease_base,
            lrclib_base,
            FAILURE_COOLDOWN,
        )
        .unwrap();

        let track = sample_track("BV1badcache", "999", "Recover", "Artist");
        let doc = service.get_lyrics(&track, 0).await.unwrap().unwrap();
        assert_eq!(doc.source, "网易云音乐");
        assert_eq!(doc.lines[0].text, "Recovered");
        assert_eq!(netease_hits.load(Ordering::SeqCst), 2);

        let disk_doc: LyricsDocument =
            serde_json::from_str(&fs::read_to_string(&cached_file).unwrap()).unwrap();
        assert_eq!(disk_doc.lines[0].text, "Recovered");

        let _ = fs::remove_dir_all(&cache_dir);
    }

    #[tokio::test]
    async fn falls_back_to_lrclib_when_netease_fails_or_is_empty() {
        let cache_dir = unique_temp_dir("lrclib");
        let (netease_base, netease_hits) =
            spawn_mock_server(Arc::new(|_| (200, r#"{"code":200,"result":{}}"#.to_string())))
                .await;
        let (lrclib_base, lrclib_hits) = spawn_mock_server(Arc::new(|path| {
            if path.starts_with("/api/search?q=") {
                (
                    200,
                    serde_json::json!([
                        {
                            "trackName": "Test Song",
                            "artistName": "Test Artist",
                            "syncedLyrics": "[00:02.00]From LRCLIB\n[00:05.50]Line Two\n"
                        }
                    ])
                    .to_string(),
                )
            } else {
                (404, "[]".to_string())
            }
        }))
        .await;
        let (bili_base, bili_hits) =
            spawn_mock_server(Arc::new(|_| (500, "{}".to_string()))).await;

        let bili = Arc::new(BiliClient::with_test_endpoints(bili_base.clone(), bili_base).unwrap());
        let service = LyricsService::with_test_endpoints(
            bili,
            cache_dir.clone(),
            netease_base,
            lrclib_base,
            FAILURE_COOLDOWN,
        )
        .unwrap();

        let track = sample_track("BV1lrclib01", "222", "Test Song", "Test Artist");
        let doc = service.get_lyrics(&track, 0).await.unwrap().unwrap();
        assert_eq!(doc.source, "LRCLIB");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].time_ms, 2_000);
        assert_eq!(doc.lines[0].text, "From LRCLIB");
        assert_eq!(netease_hits.load(Ordering::SeqCst), 1);
        assert_eq!(lrclib_hits.load(Ordering::SeqCst), 1);
        assert_eq!(bili_hits.load(Ordering::SeqCst), 0);

        let _ = fs::remove_dir_all(&cache_dir);
    }

    #[tokio::test]
    async fn falls_back_to_bilibili_cc_subtitles_when_netease_and_lrclib_miss() {
        let cache_dir = unique_temp_dir("bilicc");
        let (netease_base, netease_hits) =
            spawn_mock_server(Arc::new(|_| (500, "{}".to_string()))).await;
        let (lrclib_base, lrclib_hits) =
            spawn_mock_server(Arc::new(|_| (200, "[]".to_string()))).await;

        let subtitle_url_slot: Arc<std::sync::Mutex<String>> =
            Arc::new(std::sync::Mutex::new(String::new()));
        let slot_for_handler = Arc::clone(&subtitle_url_slot);
        let (bili_base, bili_hits) = spawn_mock_server(Arc::new(move |path| {
            if path.starts_with("/x/player/v2") {
                let sub_url = slot_for_handler.lock().unwrap().clone();
                (
                    200,
                    serde_json::json!({
                        "code": 0,
                        "data": {
                            "subtitle": {
                                "subtitles": [
                                    { "subtitle_url": sub_url }
                                ]
                            }
                        }
                    })
                    .to_string(),
                )
            } else if path == "/subs/ai.json" {
                (
                    200,
                    serde_json::json!({
                        "body": [
                            { "from": 1.25, "to": 3.0, "content": "字幕第一句" },
                            { "from": 4.5, "to": 6.0, "content": "  " },
                            { "from": 6.0, "to": 8.0, "content": "字幕第二句" }
                        ]
                    })
                    .to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        }))
        .await;
        *subtitle_url_slot.lock().unwrap() = format!("{bili_base}/subs/ai.json");

        let bili = Arc::new(BiliClient::with_test_endpoints(bili_base.clone(), bili_base).unwrap());
        let service = LyricsService::with_test_endpoints(
            bili,
            cache_dir.clone(),
            netease_base,
            lrclib_base,
            FAILURE_COOLDOWN,
        )
        .unwrap();

        let track = sample_track("BV1ccsub001", "333", "Unknown Track", "Unknown Artist");
        let doc = service.get_lyrics(&track, 100).await.unwrap().unwrap();
        assert_eq!(doc.source, "B站字幕");
        assert_eq!(doc.offset_ms, 100);
        assert_eq!(
            doc.lines,
            vec![
                LyricLine {
                    time_ms: 1_250,
                    text: "字幕第一句".to_string(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 6_000,
                    text: "字幕第二句".to_string(),
                    translation: None,
                    words: Vec::new(),
                },
            ]
        );
        assert!(netease_hits.load(Ordering::SeqCst) >= 1);
        assert_eq!(lrclib_hits.load(Ordering::SeqCst), 1);
        assert_eq!(bili_hits.load(Ordering::SeqCst), 2);

        let _ = fs::remove_dir_all(&cache_dir);
    }

    #[tokio::test]
    async fn all_sources_miss_triggers_cooldown_then_retries_after_expiry() {
        let cache_dir = unique_temp_dir("cooldown");
        let (netease_base, netease_hits) =
            spawn_mock_server(Arc::new(|_| (200, r#"{"code":200,"result":{}}"#.to_string())))
                .await;
        let (lrclib_base, lrclib_hits) =
            spawn_mock_server(Arc::new(|_| (200, "[]".to_string()))).await;
        let (bili_base, bili_hits) = spawn_mock_server(Arc::new(|_| {
            (
                200,
                r#"{"code":0,"data":{"subtitle":{"subtitles":[]}}}"#.to_string(),
            )
        }))
        .await;

        let bili = Arc::new(BiliClient::with_test_endpoints(bili_base.clone(), bili_base).unwrap());
        let service = LyricsService::with_test_endpoints(
            bili,
            cache_dir.clone(),
            netease_base,
            lrclib_base,
            Duration::from_millis(80),
        )
        .unwrap();

        let track = sample_track("BV1miss0001", "444", "No Lyrics Anywhere", "Nobody");
        assert!(service.get_lyrics(&track, 0).await.unwrap().is_none());
        assert_eq!(netease_hits.load(Ordering::SeqCst), 1);
        assert_eq!(lrclib_hits.load(Ordering::SeqCst), 1);
        assert_eq!(bili_hits.load(Ordering::SeqCst), 1);

        // Within cooldown: zero additional network requests.
        assert!(service.get_lyrics(&track, 0).await.unwrap().is_none());
        assert_eq!(netease_hits.load(Ordering::SeqCst), 1);
        assert_eq!(lrclib_hits.load(Ordering::SeqCst), 1);
        assert_eq!(bili_hits.load(Ordering::SeqCst), 1);

        // After cooldown expires: retries all 3 sources.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(service.get_lyrics(&track, 0).await.unwrap().is_none());
        assert_eq!(netease_hits.load(Ordering::SeqCst), 2);
        assert_eq!(lrclib_hits.load(Ordering::SeqCst), 2);
        assert_eq!(bili_hits.load(Ordering::SeqCst), 2);

        let _ = fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn search_pickers_match_bidirectionally_and_reject_zero_score_candidates() {
        let netease_unrelated = serde_json::json!({
            "code": 200,
            "result": {
                "songs": [
                    { "id": 1, "name": "Unrelated Song", "artists": [{ "name": "Stranger" }] }
                ]
            }
        });
        assert_eq!(pick_netease_song_id(&netease_unrelated, "东风破", "周杰伦"), None);

        let netease_shorter = serde_json::json!({
            "code": 200,
            "result": {
                "songs": [
                    { "id": 42, "name": "稻香", "artists": [{ "name": "Other" }] }
                ]
            }
        });
        assert_eq!(
            pick_netease_song_id(&netease_shorter, "稻香 - 周杰伦", "周杰伦").as_deref(),
            Some("42")
        );

        let lrclib_unrelated = serde_json::json!([
            {
                "trackName": "Completely Different",
                "artistName": "Someone Else",
                "syncedLyrics": "[00:01.00]Wrong lyrics\n"
            }
        ]);
        assert_eq!(pick_lrclib_lines(&lrclib_unrelated, "东风破", "周杰伦"), None);
    }

    #[tokio::test]
    async fn unrelated_netease_result_falls_through_to_bilibili_cc() {
        let cache_dir = unique_temp_dir("unrelated");
        let (netease_base, netease_hits) = spawn_mock_server(Arc::new(|path| {
            if path.starts_with("/api/search/get/web") {
                (
                    200,
                    r#"{"code":200,"result":{"songs":[{"id":999,"name":"Totally Unrelated","artists":[{"name":"Nobody"}]}]}}"#
                        .to_string(),
                )
            } else {
                (
                    200,
                    r#"{"code":200,"lrc":{"lyric":"[00:01.00]Wrong lyrics\n"}}"#.to_string(),
                )
            }
        }))
        .await;
        let (lrclib_base, lrclib_hits) = spawn_mock_server(Arc::new(|_| {
            (
                200,
                serde_json::json!([
                    {
                        "trackName": "Also Wrong",
                        "artistName": "Stranger",
                        "syncedLyrics": "[00:01.00]Wrong LRCLIB\n"
                    }
                ])
                .to_string(),
            )
        }))
        .await;

        let subtitle_url_slot: Arc<std::sync::Mutex<String>> =
            Arc::new(std::sync::Mutex::new(String::new()));
        let slot_for_handler = Arc::clone(&subtitle_url_slot);
        let (bili_base, bili_hits) = spawn_mock_server(Arc::new(move |path| {
            if path.starts_with("/x/player/v2") {
                let sub_url = slot_for_handler.lock().unwrap().clone();
                (
                    200,
                    serde_json::json!({
                        "code": 0,
                        "data": {
                            "subtitle": {
                                "subtitles": [{ "subtitle_url": sub_url }]
                            }
                        }
                    })
                    .to_string(),
                )
            } else if path == "/subs/right.json" {
                (
                    200,
                    serde_json::json!({
                        "body": [{ "from": 2.0, "to": 4.0, "content": "正确的字幕" }]
                    })
                    .to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        }))
        .await;
        *subtitle_url_slot.lock().unwrap() = format!("{bili_base}/subs/right.json");

        let bili = Arc::new(BiliClient::with_test_endpoints(bili_base.clone(), bili_base).unwrap());
        let service = LyricsService::with_test_endpoints(
            bili,
            cache_dir.clone(),
            netease_base,
            lrclib_base,
            FAILURE_COOLDOWN,
        )
        .unwrap();

        let track = sample_track("BV1unrel001", "555", "罕见原创曲", "小众作者");
        let doc = service.get_lyrics(&track, 0).await.unwrap().unwrap();
        assert_eq!(doc.source, "B站字幕");
        assert_eq!(doc.lines[0].text, "正确的字幕");
        // Search hit once, lyric endpoint never called because candidate scored 0.
        assert_eq!(netease_hits.load(Ordering::SeqCst), 1);
        assert_eq!(lrclib_hits.load(Ordering::SeqCst), 1);
        assert_eq!(bili_hits.load(Ordering::SeqCst), 2);

        let _ = fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn bilibili_cc_subtitle_selection_prioritizes_chinese_tracks() {
        let with_zh_cn = vec![
            serde_json::json!({ "lan": "en-US", "subtitle_url": "//aisub.hdslb.com/en.json" }),
            serde_json::json!({ "lan": "ai-zh", "subtitle_url": "//aisub.hdslb.com/ai-zh.json" }),
            serde_json::json!({ "lan": "zh-CN", "subtitle_url": "//aisub.hdslb.com/zh-cn.json" }),
        ];
        assert_eq!(
            select_bilibili_subtitle_url(&with_zh_cn).as_deref(),
            Some("https://aisub.hdslb.com/zh-cn.json")
        );

        let with_ai_zh = vec![
            serde_json::json!({ "lan": "en-US", "subtitle_url": "//aisub.hdslb.com/en.json" }),
            serde_json::json!({ "lan": "ai-zh", "subtitle_url": "//aisub.hdslb.com/ai-zh.json" }),
        ];
        assert_eq!(
            select_bilibili_subtitle_url(&with_ai_zh).as_deref(),
            Some("https://aisub.hdslb.com/ai-zh.json")
        );

        let with_zh_hans_and_tw = vec![
            serde_json::json!({ "lan": "zh-TW", "subtitle_url": "//aisub.hdslb.com/zh-tw.json" }),
            serde_json::json!({ "lan": "zh-Hans", "subtitle_url": "//aisub.hdslb.com/zh-hans.json" }),
        ];
        assert_eq!(
            select_bilibili_subtitle_url(&with_zh_hans_and_tw).as_deref(),
            Some("https://aisub.hdslb.com/zh-hans.json")
        );

        let fallback_only = vec![
            serde_json::json!({ "lan": "ja", "subtitle_url": "https://aisub.hdslb.com/ja.json" }),
            serde_json::json!({ "lan": "en-US", "subtitle_url": "https://aisub.hdslb.com/en.json" }),
        ];
        assert_eq!(
            select_bilibili_subtitle_url(&fallback_only).as_deref(),
            Some("https://aisub.hdslb.com/ja.json")
        );

        let invalid_zh_cn_falls_back_to_ai_zh = vec![
            serde_json::json!({ "lan": "zh-CN", "subtitle_url": "   " }),
            serde_json::json!({ "lan": "zh-CN", "subtitle_url": "invalid-relative-url" }),
            serde_json::json!({ "lan": "ai-zh", "subtitle_url": "//aisub.hdslb.com/ai-zh.json" }),
        ];
        assert_eq!(
            select_bilibili_subtitle_url(&invalid_zh_cn_falls_back_to_ai_zh).as_deref(),
            Some("https://aisub.hdslb.com/ai-zh.json")
        );
    }
}

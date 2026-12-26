use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::bili::client::{BiliClient, BiliHeaders};
use crate::error::{BiliError, Result};
use crate::models::{Artist, AudioQuality, BiliCollection, CollectionKind, PageInfo, Track, TrackId};

pub const QUALITY_K64: u32 = 30216;
pub const QUALITY_K132: u32 = 30232;
pub const QUALITY_K192: u32 = 30280;
pub const QUALITY_DOLBY: u32 = 30250;
pub const QUALITY_HIRES: u32 = 30251;

/// Resolved audio stream metadata ready for playback.
///
/// For non-DASH `durl` fallback streams, `quality_code` is `0`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStream {
    pub url: String,
    pub backup_urls: Vec<String>,
    pub quality: AudioQuality,
    pub quality_code: u32,
    pub size_bytes: Option<u64>,
    pub headers: BiliHeaders,
}

/// High-level Bilibili music API client built on top of [`BiliClient`].
#[derive(Clone, Debug)]
pub struct BiliApi {
    client: Arc<BiliClient>,
}

impl BiliApi {
    pub fn new(client: Arc<BiliClient>) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &Arc<BiliClient> {
        &self.client
    }

    /// Search videos via `/x/web-interface/search/type` (`search_type=video`, `page_size=42`),
    /// with direct `BV1...` lookup via `/x/web-interface/view` and fallback to `/x/web-interface/search/all/v2`.
    pub async fn search(&self, keyword: &str, page: u32) -> Result<Vec<Track>> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        if is_direct_bvid(trimmed) {
            let (track, pages) = self.video_details(trimmed).await?;
            if pages.len() > 1 {
                let total = pages.len() as u32;
                return Ok(pages
                    .into_iter()
                    .map(|p| Track {
                        id: TrackId::new(&track.id.bvid, p.cid),
                        title: if p.part.trim().is_empty() {
                            track.title.clone()
                        } else {
                            format!("{} - P{} {}", track.title, p.page, p.part.trim())
                        },
                        artist: track.artist.clone(),
                        duration_secs: if p.duration_secs > 0 {
                            p.duration_secs
                        } else {
                            track.duration_secs
                        },
                        cover_url: track.cover_url.clone(),
                        part_title: Some(p.part),
                        page_count: total,
                    })
                    .collect());
            }
            return Ok(vec![track]);
        }

        let page_str = page.max(1).to_string();
        if let Ok(json) = self
            .client
            .get_json(
                "/x/web-interface/search/type",
                &[
                    ("search_type", "video"),
                    ("keyword", trimmed),
                    ("page", page_str.as_str()),
                    ("page_size", "42"),
                ],
                false,
            )
            .await
        {
            if let Ok(data) = BiliClient::extract_data(json) {
                let tracks = parse_search_tracks(&data);
                if !tracks.is_empty() {
                    return Ok(tracks);
                }
            }
        }

        let json = self
            .client
            .get_json(
                "/x/web-interface/search/all/v2",
                &[("keyword", trimmed), ("page", page_str.as_str())],
                false,
            )
            .await?;
        let data = BiliClient::extract_data(json)?;
        Ok(parse_search_tracks(&data))
    }

    /// Fetch video metadata and all pages for multi-P selection via `/x/web-interface/view`.
    pub async fn video_details(&self, bvid: &str) -> Result<(Track, Vec<PageInfo>)> {
        let trimmed = bvid.trim();
        if trimmed.is_empty() {
            return Err(BiliError::InvalidArgument("bvid must not be empty".into()));
        }
        let json = self
            .client
            .get_json("/x/web-interface/view", &[("bvid", trimmed)], false)
            .await?;
        let data = BiliClient::extract_data(json)?;
        parse_video_details(&data, trimmed)
    }

    /// Search Bilibili UP主 collections (`ugc_season`) and multi-P playlist videos containing `keyword`.
    pub async fn search_collections(
        &self,
        keyword: &str,
        page: u32,
    ) -> Result<Vec<BiliCollection>> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }

        // Direct BV lookup: inspect its ugc_season / multi-P directly.
        let candidate_bvids: Vec<String> = if is_direct_bvid(trimmed) {
            vec![trimmed.to_string()]
        } else {
            let tracks = self.search(trimmed, page).await?;
            let mut seen_bvid = HashSet::new();
            tracks
                .into_iter()
                .filter_map(|t| {
                    let b = t.id.bvid.trim().to_string();
                    if b.is_empty() || !seen_bvid.insert(b.clone()) {
                        None
                    } else {
                        Some(b)
                    }
                })
                .take(18)
                .collect()
        };

        let mut collections: Vec<BiliCollection> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        for chunk in candidate_bvids.chunks(6) {
            let mut futs = Vec::with_capacity(chunk.len());
            for bvid in chunk {
                futs.push(self.fetch_view_collections(bvid));
            }
            // Drive up to 6 view requests concurrently without requiring tokio `rt` feature.
            let results = join_up_to_six(futs).await;
            for col in results.into_iter().flatten() {
                if !col.tracks.is_empty() && seen_ids.insert(col.id.clone()) {
                    collections.push(col);
                }
            }
        }

        collections.sort_by(|a, b| {
            let rank = |k: CollectionKind| match k {
                CollectionKind::UgcSeason => 0u8,
                CollectionKind::MultiP => 1u8,
            };
            rank(a.kind)
                .cmp(&rank(b.kind))
                .then_with(|| b.tracks.len().cmp(&a.tracks.len()))
        });
        Ok(collections)
    }

    async fn fetch_view_collections(&self, bvid: &str) -> Vec<BiliCollection> {
        let Ok(json) = self
            .client
            .get_json("/x/web-interface/view", &[("bvid", bvid)], false)
            .await
        else {
            return Vec::new();
        };
        let Ok(data) = BiliClient::extract_data(json) else {
            return Vec::new();
        };
        extract_collections_from_view(&data, bvid)
    }

    /// Resolve a playable audio stream via `/x/player/playurl` (`fnval=16`, `fourk=1`).
    ///
    /// Inspects `dash.flac.audio` (`30251`), `dash.dolby.audio` (`30250`), and `dash.audio`
    /// (`30280`/`30232`/`30216`). When DASH audio is missing, checks `/x/player/v2` for
    /// charge-only status and returns [`BiliError::ChargeOnlyPreview`] when locked, or a
    /// single-segment `durl` fallback URL when available.
    pub async fn resolve_audio_stream(
        &self,
        bvid: &str,
        cid: &str,
        preferred: AudioQuality,
    ) -> Result<ResolvedStream> {
        let bvid = bvid.trim();
        let cid = cid.trim();
        if bvid.is_empty() {
            return Err(BiliError::InvalidArgument(
                "bvid must not be empty".into(),
            ));
        }

        let resolved_cid = if cid.is_empty() {
            let (details, pages) = self.video_details(bvid).await?;
            pages
                .first()
                .map(|p| p.cid.trim())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let c = details.id.cid.trim();
                    (!c.is_empty()).then_some(c)
                })
                .ok_or_else(|| {
                    BiliError::Upstream(format!("video {bvid} has no playable cid"))
                })?
                .to_string()
        } else {
            cid.to_string()
        };
        let cid = resolved_cid.as_str();

        let json = self
            .client
            .get_json(
                "/x/player/playurl",
                &[
                    ("bvid", bvid),
                    ("cid", cid),
                    ("fnval", "16"),
                    ("fourk", "1"),
                ],
                false,
            )
            .await?;
        let data = BiliClient::extract_data(json)?;

        if let Some(dash) = data.get("dash").and_then(Value::as_object) {
            let candidates = collect_dash_candidates(dash);
            if let Some(picked) = select_dash_candidate(&candidates, preferred) {
                return Ok(ResolvedStream {
                    url: picked.url.clone(),
                    backup_urls: picked.backup_urls.clone(),
                    quality: quality_from_code(picked.id).unwrap_or(AudioQuality::K192),
                    quality_code: picked.id,
                    size_bytes: picked.size_bytes,
                    headers: self.client.stream_headers(),
                });
            }
        }

        if let Some(reason) = self.check_charge_only(bvid, cid).await {
            return Err(BiliError::ChargeOnlyPreview(reason));
        }

        if let Some(fallback) = parse_single_durl_fallback(&data, self.client.stream_headers()) {
            return Ok(fallback);
        }

        Err(BiliError::Upstream(format!(
            "no playable audio stream for {bvid} (cid={cid})"
        )))
    }

    async fn check_charge_only(&self, bvid: &str, cid: &str) -> Option<String> {
        let json = self
            .client
            .get_json(
                "/x/player/v2",
                &[("bvid", bvid), ("cid", cid)],
                false,
            )
            .await
            .ok()?;
        let data = BiliClient::extract_data(json).ok()?;
        let exclusive = data
            .get("is_upower_exclusive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let unlocked = data
            .get("is_upower_play")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !exclusive || unlocked {
            return None;
        }

        let title = data
            .pointer("/elec_high_level/title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let subtitle = data
            .pointer("/elec_high_level/sub_title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let msg = match (title, subtitle) {
            (Some(t), Some(s)) => format!("{t} - {s}"),
            (Some(t), None) => t.to_string(),
            (None, Some(s)) => s.to_string(),
            (None, None) => format!("{bvid} requires charging to play full audio"),
        };
        Some(msg)
    }
}

/// Strip Bilibili search `<em>` highlight tags and decode common HTML entities once.
pub fn clean_search_title(raw: &str) -> String {
    let stripped = strip_em_tags(raw);
    decode_html_entities(&stripped)
}

/// Normalize protocol-relative (`//...`) cover URLs to `https://...`.
pub fn normalize_cover_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Map a Bilibili DASH audio stream ID to [`AudioQuality`].
pub fn quality_from_code(code: u32) -> Option<AudioQuality> {
    match code {
        QUALITY_K64 => Some(AudioQuality::K64),
        QUALITY_K132 => Some(AudioQuality::K132),
        QUALITY_K192 => Some(AudioQuality::K192),
        QUALITY_DOLBY => Some(AudioQuality::Dolby),
        QUALITY_HIRES => Some(AudioQuality::HiRes),
        _ => None,
    }
}

/// Map [`AudioQuality`] to its Bilibili DASH audio stream ID.
pub fn quality_code(quality: AudioQuality) -> u32 {
    match quality {
        AudioQuality::K64 => QUALITY_K64,
        AudioQuality::K132 => QUALITY_K132,
        AudioQuality::K192 => QUALITY_K192,
        AudioQuality::Dolby => QUALITY_DOLBY,
        AudioQuality::HiRes => QUALITY_HIRES,
    }
}

/// Select the highest-quality DASH audio stream at or below `preferred`.
///
/// Compares semantic [`AudioQuality`] ordering (`K64 < K132 < K192 < Dolby < HiRes`)
/// rather than raw numeric stream IDs (since `30280 > 30251`).
pub fn pick_dash_audio<'a>(
    streams: &[(u32, &'a str)],
    preferred: AudioQuality,
) -> Option<(u32, &'a str)> {
    let mut best: Option<(AudioQuality, u32, &'a str)> = None;
    for &(id, url) in streams {
        if url.trim().is_empty() {
            continue;
        }
        let Some(quality) = quality_from_code(id) else {
            continue;
        };
        if quality > preferred {
            continue;
        }
        if best.is_none_or(|(best_q, _, _)| quality > best_q) {
            best = Some((quality, id, url));
        }
    }
    best.map(|(_, id, url)| (id, url))
}

pub(crate) fn parse_duration_secs(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return 0;
            }
            if trimmed.contains(':') {
                let parts: Vec<&str> = trimmed.split(':').collect();
                if !(2..=3).contains(&parts.len()) {
                    return 0;
                }
                let mut total = 0u64;
                for part in parts {
                    let Ok(seg) = part.trim().parse::<u64>() else {
                        return 0;
                    };
                    total = total.saturating_mul(60).saturating_add(seg);
                }
                total
            } else {
                trimmed.parse::<u64>().unwrap_or(0)
            }
        }
        _ => 0,
    }
}

struct DashCandidate {
    id: u32,
    url: String,
    backup_urls: Vec<String>,
    size_bytes: Option<u64>,
}

fn collect_dash_candidates(dash: &Map<String, Value>) -> Vec<DashCandidate> {
    let mut out = Vec::new();
    if let Some(flac) = dash.get("flac").and_then(Value::as_object) {
        let raw = flac.get("audio").or_else(|| flac.get("dash"));
        push_stream_entries(raw, Some(QUALITY_HIRES), &mut out);
    }
    if let Some(dolby) = dash.get("dolby").and_then(Value::as_object) {
        let raw = dolby.get("audio").or_else(|| dolby.get("dash"));
        push_stream_entries(raw, Some(QUALITY_DOLBY), &mut out);
    }
    push_stream_entries(dash.get("audio"), None, &mut out);
    out
}

fn push_stream_entries(raw: Option<&Value>, default_id: Option<u32>, out: &mut Vec<DashCandidate>) {
    match raw {
        Some(Value::Object(obj)) => {
            if let Some(candidate) = parse_dash_candidate(obj, default_id) {
                out.push(candidate);
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(obj) = item.as_object() {
                    if let Some(candidate) = parse_dash_candidate(obj, default_id) {
                        out.push(candidate);
                    }
                }
            }
        }
        _ => {}
    }
}

fn is_mcdn_or_p2p_url(url: &str) -> bool {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host.contains(".mcdn.bilivideo.")
        || host.contains(".szbdyd.com")
        || host.contains(".pcdn.")
}

fn prioritize_cdn_urls(base_url: String, raw_backups: Vec<String>) -> (String, Vec<String>) {
    let mut deduped = Vec::with_capacity(1 + raw_backups.len());
    deduped.push(base_url);
    for candidate in raw_backups {
        if !candidate.is_empty() && !deduped.contains(&candidate) {
            deduped.push(candidate);
        }
    }

    let (mut preferred, mut fallback): (Vec<String>, Vec<String>) = deduped
        .into_iter()
        .partition(|u| !is_mcdn_or_p2p_url(u));
    preferred.append(&mut fallback);

    let mut iter = preferred.into_iter();
    let primary = iter.next().unwrap_or_default();
    let backups: Vec<String> = iter.collect();
    (primary, backups)
}

fn parse_dash_candidate(obj: &Map<String, Value>, default_id: Option<u32>) -> Option<DashCandidate> {
    let base_url = obj
        .get("baseUrl")
        .or_else(|| obj.get("base_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let parsed_id = obj
        .get("id")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0);
    let id = parsed_id.or(default_id)?;
    let raw_backups = parse_string_array(
        obj.get("backupUrl").or_else(|| obj.get("backup_url")),
    );
    let (url, backup_urls) = prioritize_cdn_urls(base_url, raw_backups);
    let size_bytes = parse_positive_u64(obj.get("size"));
    Some(DashCandidate {
        id,
        url,
        backup_urls,
        size_bytes,
    })
}

fn select_dash_candidate(candidates: &[DashCandidate], preferred: AudioQuality) -> Option<&DashCandidate> {
    let pairs: Vec<(u32, &str)> = candidates
        .iter()
        .map(|c| (c.id, c.url.as_str()))
        .collect();
    if let Some((picked_id, picked_url)) = pick_dash_audio(&pairs, preferred) {
        return candidates
            .iter()
            .find(|c| c.id == picked_id && c.url == picked_url);
    }
    candidates
        .iter()
        .filter_map(|c| quality_from_code(c.id).map(|q| (q, c)))
        .min_by_key(|(q, _)| *q)
        .map(|(_, c)| c)
}

fn parse_single_durl_fallback(data: &Value, headers: BiliHeaders) -> Option<ResolvedStream> {
    let durl = data.get("durl").and_then(Value::as_array)?;
    if durl.len() != 1 {
        return None;
    }
    let first = durl[0].as_object()?;
    let url = first
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let backup_urls = parse_string_array(first.get("backup_url"));
    let size_bytes = parse_positive_u64(first.get("size"));
    Some(ResolvedStream {
        url,
        backup_urls,
        quality: AudioQuality::K132,
        quality_code: 0,
        size_bytes,
        headers,
    })
}

fn is_direct_bvid(keyword: &str) -> bool {
    keyword.starts_with("BV1")
        && keyword.len() >= 10
        && keyword.len() <= 16
        && keyword.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn parse_search_track_item(item: &Value) -> Option<Track> {
    let bvid = item
        .get("bvid")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if bvid.is_empty() {
        return None;
    }
    let cid = json_id_to_string(item.get("cid"));
    let title = clean_search_title(item.get("title").and_then(Value::as_str).unwrap_or(""));
    let author_name =
        decode_html_entities(item.get("author").and_then(Value::as_str).unwrap_or(""));
    let artist_id = json_mid_to_option(item.get("mid"));
    let duration_secs = parse_duration_secs(item.get("duration"));
    let cover_url = normalize_cover_url(item.get("pic").and_then(Value::as_str).unwrap_or(""));
    let page_count = item
        .get("videos")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(1)
        .max(1);
    Some(Track {
        id: TrackId::new(bvid, cid),
        title,
        artist: Artist {
            id: artist_id,
            name: author_name,
        },
        duration_secs,
        cover_url,
        page_count,
        part_title: None,
    })
}

fn parse_search_tracks(data: &Value) -> Vec<Track> {
    let Some(entries) = data.get("result").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut tracks = Vec::new();
    for entry in entries {
        if let Some(result_type) = entry.get("result_type").and_then(Value::as_str) {
            if result_type != "video" {
                continue;
            }
            if let Some(items) = entry.get("data").and_then(Value::as_array) {
                for item in items {
                    if let Some(track) = parse_search_track_item(item) {
                        tracks.push(track);
                    }
                }
            }
            continue;
        }
        if let Some(track) = parse_search_track_item(entry) {
            tracks.push(track);
        }
    }
    tracks
}

fn parse_video_details(data: &Value, fallback_bvid: &str) -> Result<(Track, Vec<PageInfo>)> {
    let obj = data
        .as_object()
        .ok_or_else(|| BiliError::Upstream("view response missing data object".into()))?;
    let bvid = obj
        .get("bvid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_bvid);
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let cover_url = normalize_cover_url(obj.get("pic").and_then(Value::as_str).unwrap_or(""));
    let owner = obj.get("owner");
    let artist = Artist {
        id: json_mid_to_option(owner.and_then(|o| o.get("mid"))),
        name: owner
            .and_then(|o| o.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };

    let mut pages = Vec::new();
    if let Some(raw_pages) = obj.get("pages").and_then(Value::as_array) {
        for (idx, p) in raw_pages.iter().enumerate() {
            let page_num = p
                .get("page")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or((idx + 1) as u32);
            let cid = json_id_to_string(p.get("cid"));
            let part = p
                .get("part")
                .or_else(|| p.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let duration_secs = parse_duration_secs(p.get("duration"));
            pages.push(PageInfo {
                page: page_num,
                cid,
                part,
                duration_secs,
            });
        }
    }

    let primary_cid = pages
        .first()
        .map(|p| p.cid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| json_id_to_string(obj.get("cid")));
    let duration_secs = pages
        .first()
        .map(|p| p.duration_secs)
        .filter(|&d| d > 0)
        .unwrap_or_else(|| parse_duration_secs(obj.get("duration")));
    let page_count = if !pages.is_empty() {
        pages.len() as u32
    } else {
        obj.get("videos")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(1)
            .max(1)
    };
    let part_title = if pages.len() > 1 {
        pages.first().map(|p| p.part.clone()).filter(|s| !s.is_empty())
    } else {
        None
    };

    let track = Track {
        id: TrackId::new(bvid, primary_cid),
        title,
        artist,
        duration_secs,
        cover_url,
        page_count,
        part_title,
    };
    Ok((track, pages))
}

async fn join_up_to_six<F, T>(mut futs: Vec<F>) -> Vec<T>
where
    F: std::future::Future<Output = T>,
{
    match futs.len() {
        0 => Vec::new(),
        1 => vec![futs.remove(0).await],
        2 => {
            let f0 = futs.remove(0);
            let f1 = futs.remove(0);
            let (r0, r1) = tokio::join!(f0, f1);
            vec![r0, r1]
        }
        3 => {
            let f0 = futs.remove(0);
            let f1 = futs.remove(0);
            let f2 = futs.remove(0);
            let (r0, r1, r2) = tokio::join!(f0, f1, f2);
            vec![r0, r1, r2]
        }
        4 => {
            let f0 = futs.remove(0);
            let f1 = futs.remove(0);
            let f2 = futs.remove(0);
            let f3 = futs.remove(0);
            let (r0, r1, r2, r3) = tokio::join!(f0, f1, f2, f3);
            vec![r0, r1, r2, r3]
        }
        5 => {
            let f0 = futs.remove(0);
            let f1 = futs.remove(0);
            let f2 = futs.remove(0);
            let f3 = futs.remove(0);
            let f4 = futs.remove(0);
            let (r0, r1, r2, r3, r4) = tokio::join!(f0, f1, f2, f3, f4);
            vec![r0, r1, r2, r3, r4]
        }
        _ => {
            let f0 = futs.remove(0);
            let f1 = futs.remove(0);
            let f2 = futs.remove(0);
            let f3 = futs.remove(0);
            let f4 = futs.remove(0);
            let f5 = futs.remove(0);
            let (r0, r1, r2, r3, r4, r5) = tokio::join!(f0, f1, f2, f3, f4, f5);
            vec![r0, r1, r2, r3, r4, r5]
        }
    }
}

/// Extract Bilibili UP主 `ugc_season` and/or multi-P (`pages.len() >= 2`) collections from a
/// `/x/web-interface/view` `data` object.
pub fn extract_collections_from_view(data: &Value, fallback_bvid: &str) -> Vec<BiliCollection> {
    let mut out = Vec::new();
    let owner_obj = data.get("owner");
    let default_owner = Artist {
        id: json_mid_to_option(owner_obj.and_then(|o| o.get("mid"))),
        name: owner_obj
            .and_then(|o| o.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
    };

    if let Some(season) = data.get("ugc_season").and_then(Value::as_object) {
        let season_id = json_id_to_string(season.get("id"));
        let title = clean_search_title(
            season
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let cover_url = normalize_cover_url(
            season
                .get("cover")
                .and_then(Value::as_str)
                .or_else(|| data.get("pic").and_then(Value::as_str))
                .unwrap_or(""),
        );
        let mut tracks = Vec::new();
        if let Some(sections) = season.get("sections").and_then(Value::as_array) {
            for sec in sections {
                let Some(episodes) = sec.get("episodes").and_then(Value::as_array) else {
                    continue;
                };
                for ep in episodes {
                    let bvid = ep
                        .get("bvid")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if bvid.is_empty() {
                        continue;
                    }
                    let cid = json_id_to_string(ep.get("cid"))
                        .trim()
                        .to_string();
                    let ep_title = clean_search_title(
                        ep.get("title")
                            .and_then(Value::as_str)
                            .or_else(|| ep.pointer("/arc/title").and_then(Value::as_str))
                            .unwrap_or(""),
                    );
                    let duration_secs = parse_duration_secs(
                        ep.pointer("/arc/duration")
                            .or_else(|| ep.pointer("/page/duration")),
                    );
                    let pic = normalize_cover_url(
                        ep.pointer("/arc/pic")
                            .and_then(Value::as_str)
                            .unwrap_or(&cover_url),
                    );
                    let ep_author = ep
                        .pointer("/arc/author/name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|name| Artist {
                            id: json_mid_to_option(ep.pointer("/arc/author/mid")),
                            name: name.to_string(),
                        })
                        .unwrap_or_else(|| default_owner.clone());
                    tracks.push(Track {
                        id: TrackId::new(bvid, cid),
                        title: if ep_title.is_empty() {
                            bvid.to_string()
                        } else {
                            ep_title
                        },
                        artist: ep_author,
                        duration_secs,
                        cover_url: pic,
                        page_count: 1,
                        part_title: None,
                    });
                }
            }
        }
        if !season_id.is_empty() && tracks.len() >= 2 {
            out.push(BiliCollection {
                id: format!("season:{season_id}"),
                kind: CollectionKind::UgcSeason,
                title: if title.is_empty() {
                    format!("{} 的合集", default_owner.name)
                } else {
                    title
                },
                owner: default_owner.clone(),
                cover_url,
                tracks,
            });
        }
    }

    if let Ok((base_track, pages)) = parse_video_details(data, fallback_bvid) {
        if pages.len() >= 2 {
            let total = pages.len() as u32;
            let tracks: Vec<Track> = pages
                .into_iter()
                .map(|p| Track {
                    id: TrackId::new(&base_track.id.bvid, p.cid),
                    title: if p.part.trim().is_empty() {
                        format!("{} (P{})", base_track.title, p.page)
                    } else {
                        p.part.trim().to_string()
                    },
                    artist: base_track.artist.clone(),
                    duration_secs: if p.duration_secs > 0 {
                        p.duration_secs
                    } else {
                        base_track.duration_secs
                    },
                    cover_url: base_track.cover_url.clone(),
                    page_count: total,
                    part_title: Some(p.part),
                })
                .collect();
            out.push(BiliCollection {
                id: format!("multip:{}", base_track.id.bvid),
                kind: CollectionKind::MultiP,
                title: base_track.title,
                owner: base_track.artist,
                cover_url: base_track.cover_url,
                tracks,
            });
        }
    }

    out
}

pub(crate) fn json_id_to_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn json_mid_to_option(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::Number(n)) => n.as_i64().filter(|&v| v > 0).map(|v| v.to_string()),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == "0" {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        _ => None,
    }
}

fn parse_positive_u64(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(n)) => n.as_u64().filter(|&v| v > 0),
        Some(Value::String(s)) => s.trim().parse::<u64>().ok().filter(|&v| v > 0),
        _ => None,
    }
}

fn parse_string_array(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn strip_em_tags(raw: &str) -> String {
    if !raw.contains('<') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after_lt = &rest[lt..];
        if is_em_tag_prefix(after_lt) {
            if let Some(gt) = after_lt.find('>') {
                rest = &after_lt[gt + 1..];
                continue;
            }
        }
        out.push('<');
        rest = &after_lt[1..];
    }
    out.push_str(rest);
    out
}

fn is_em_tag_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 4
        && bytes[0] == b'<'
        && bytes[1].eq_ignore_ascii_case(&b'e')
        && bytes[2].eq_ignore_ascii_case(&b'm')
        && (bytes[3] == b'>' || bytes[3].is_ascii_whitespace())
    {
        return true;
    }
    bytes.len() >= 5
        && bytes[0] == b'<'
        && bytes[1] == b'/'
        && bytes[2].eq_ignore_ascii_case(&b'e')
        && bytes[3].eq_ignore_ascii_case(&b'm')
        && (bytes[4] == b'>' || bytes[4].is_ascii_whitespace())
}

fn decode_html_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let next_semi = after_amp.find(';');
        let next_amp = after_amp.find('&');
        if let Some(semi) = next_semi {
            if next_amp.is_none_or(|a| semi < a) {
                let entity = &after_amp[..semi];
                if let Some(decoded) = decode_entity_body(entity) {
                    out.push_str(&decoded);
                    rest = &after_amp[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn decode_entity_body(body: &str) -> Option<String> {
    match body {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        "nbsp" => Some(" ".to_string()),
        _ if body.starts_with('#') => decode_numeric_entity(&body[1..]),
        _ => None,
    }
}

fn decode_numeric_entity(digits: &str) -> Option<String> {
    let code = if let Some(hex) = digits.strip_prefix('x').or_else(|| digits.strip_prefix('X')) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()?
    } else {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u32>().ok()?
    };
    if code == 0 {
        return None;
    }
    char::from_u32(code).map(|c| c.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::bili::client::BiliClient;
    use crate::error::BiliError;
    use crate::models::AudioQuality;

    #[derive(Clone, Debug)]
    struct RecordedRequest {
        request_line: String,
    }

    struct MockResponse {
        status: u16,
        body: String,
    }

    async fn spawn_mock_server<F>(handler: F) -> (String, Arc<std::sync::Mutex<Vec<RecordedRequest>>>)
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
                    let request_line = header_text.split("\r\n").next().unwrap_or_default().to_string();

                    let req = RecordedRequest { request_line };
                    let idx = counter.fetch_add(1, Ordering::SeqCst);
                    recorded.lock().unwrap().push(req.clone());

                    let resp = handler(&req, idx);
                    let raw = format!(
                        "HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.status,
                        resp.body.len(),
                        resp.body
                    );
                    let _ = socket.write_all(raw.as_bytes()).await;
                });
            }
        });

        (format!("http://{addr}"), recorded)
    }

    #[test]
    fn strips_bilibili_search_em_tags_and_html_entities() {
        let raw = "【<em class=\"keyword\">翻唱</em>】夜に駆ける &amp; Live";
        assert_eq!(clean_search_title(raw), "【翻唱】夜に駆ける & Live");
    }

    #[test]
    fn clean_search_title_decodes_entities_once_and_preserves_non_em_brackets() {
        let raw = "<EM class=\"keyword\">A</EM> &lt;em&gt;B&lt;/em&gt; &quot;C&quot; &#39;D&#39; &#x27;E&#x27; &amp;lt; &nbsp;<3";
        assert_eq!(
            clean_search_title(raw),
            "A <em>B</em> \"C\" 'D' 'E' &lt;  <3"
        );
    }

    #[test]
    fn normalize_cover_url_upgrades_protocol_relative() {
        assert_eq!(
            normalize_cover_url("//i0.hdslb.com/bfs/archive/abc.jpg"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg"
        );
        assert_eq!(
            normalize_cover_url("https://i0.hdslb.com/bfs/archive/abc.jpg"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg"
        );
        assert_eq!(normalize_cover_url(""), "");
    }

    #[test]
    fn parse_duration_secs_handles_strings_and_numbers() {
        assert_eq!(parse_duration_secs(Some(&serde_json::json!("4:23"))), 263);
        assert_eq!(parse_duration_secs(Some(&serde_json::json!("1:02:03"))), 3723);
        assert_eq!(parse_duration_secs(Some(&serde_json::json!(185))), 185);
        assert_eq!(parse_duration_secs(Some(&serde_json::json!("90"))), 90);
        assert_eq!(parse_duration_secs(None), 0);
    }

    #[test]
    fn dash_quality_selects_highest_available_at_or_below_preferred() {
        let streams = vec![
            (30216, "https://a/64"),
            (30232, "https://a/132"),
            (30280, "https://a/192"),
        ];
        let picked = pick_dash_audio(&streams, AudioQuality::HiRes).unwrap();
        assert_eq!(picked.0, 30280);
        let picked_mid = pick_dash_audio(&streams, AudioQuality::K132).unwrap();
        assert_eq!(picked_mid.0, 30232);
    }

    #[test]
    fn dash_quality_orders_dolby_and_hires_above_k192_despite_lower_ids() {
        let streams = vec![
            (30280, "https://a/192"),
            (30250, "https://a/dolby"),
            (30251, "https://a/hires"),
        ];
        assert_eq!(pick_dash_audio(&streams, AudioQuality::K192).unwrap().0, 30280);
        assert_eq!(pick_dash_audio(&streams, AudioQuality::Dolby).unwrap().0, 30250);
        assert_eq!(pick_dash_audio(&streams, AudioQuality::HiRes).unwrap().0, 30251);
        assert_eq!(pick_dash_audio(&streams, AudioQuality::K64), None);
    }

    #[tokio::test]
    async fn search_parses_video_bucket_and_normalizes_fields() {
        let (base, recorded) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            body: r#"{
                "code": 0,
                "data": {
                    "result": [
                        { "result_type": "bili_user", "data": [{ "uname": "ignored" }] },
                        {
                            "result_type": "video",
                            "data": [
                                {
                                    "bvid": "BV1abc123",
                                    "title": "【<em class=\"keyword\">翻唱</em>】Test &amp; Song",
                                    "author": "UP &amp; Co",
                                    "mid": 42,
                                    "duration": "3:45",
                                    "pic": "//i0.hdslb.com/bfs/archive/cover.jpg",
                                    "videos": 2
                                },
                                {
                                    "bvid": "",
                                    "title": "skip me"
                                }
                            ]
                        }
                    ]
                }
            }"#
            .into(),
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints(base.clone(), base).unwrap());
        let api = BiliApi::new(client);
        let tracks = api.search("翻唱", 2).await.unwrap();

        assert_eq!(tracks.len(), 1);
        let track = &tracks[0];
        assert_eq!(track.id.bvid, "BV1abc123");
        assert_eq!(track.id.cid, "");
        assert_eq!(track.title, "【翻唱】Test & Song");
        assert_eq!(track.artist.id.as_deref(), Some("42"));
        assert_eq!(track.artist.name, "UP & Co");
        assert_eq!(track.duration_secs, 225);
        assert_eq!(track.cover_url, "https://i0.hdslb.com/bfs/archive/cover.jpg");
        assert_eq!(track.page_count, 2);
        assert_eq!(track.part_title, None);

        let reqs = recorded.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].request_line.starts_with("GET /x/web-interface/search/type?"));
        assert!(reqs[0].request_line.contains("search_type=video"));
        assert!(reqs[0].request_line.contains("page=2"));
        assert!(reqs[0].request_line.contains("page_size=42"));
    }

    #[tokio::test]
    async fn video_details_returns_primary_track_and_all_pages() {
        let (base, recorded) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            body: r#"{
                "code": 0,
                "data": {
                    "bvid": "BV1multi",
                    "title": "Live Album",
                    "pic": "//i0.hdslb.com/bfs/archive/album.jpg",
                    "duration": 500,
                    "videos": 2,
                    "owner": { "mid": 99, "name": "Band" },
                    "pages": [
                        { "page": 1, "cid": 111, "part": "Track One", "duration": 200 },
                        { "page": 2, "cid": 222, "part": "Track Two", "duration": 300 }
                    ]
                }
            }"#
            .into(),
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints(base.clone(), base).unwrap());
        let api = BiliApi::new(client);
        let (track, pages) = api.video_details("BV1multi").await.unwrap();

        assert_eq!(track.id.bvid, "BV1multi");
        assert_eq!(track.id.cid, "111");
        assert_eq!(track.title, "Live Album");
        assert_eq!(track.artist.id.as_deref(), Some("99"));
        assert_eq!(track.artist.name, "Band");
        assert_eq!(track.duration_secs, 200);
        assert_eq!(track.cover_url, "https://i0.hdslb.com/bfs/archive/album.jpg");
        assert_eq!(track.page_count, 2);
        assert_eq!(track.part_title.as_deref(), Some("Track One"));

        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].page, 1);
        assert_eq!(pages[0].cid, "111");
        assert_eq!(pages[0].part, "Track One");
        assert_eq!(pages[0].duration_secs, 200);
        assert_eq!(pages[1].page, 2);
        assert_eq!(pages[1].cid, "222");
        assert_eq!(pages[1].part, "Track Two");
        assert_eq!(pages[1].duration_secs, 300);

        let reqs = recorded.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].request_line.contains("/x/web-interface/view?bvid=BV1multi"));
    }

    #[tokio::test]
    async fn resolve_audio_stream_inspects_flac_dolby_and_standard_dash() {
        let (base, recorded) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            body: r#"{
                "code": 0,
                "data": {
                    "dash": {
                        "flac": {
                            "audio": {
                                "id": 30251,
                                "baseUrl": "https://cdn.example/hires.flac",
                                "backupUrl": ["https://cdn2.example/hires.flac"],
                                "size": 999999
                            }
                        },
                        "dolby": {
                            "audio": [
                                {
                                    "id": 30250,
                                    "base_url": "https://cdn.example/dolby.m4s",
                                    "size": 555555
                                }
                            ]
                        },
                        "audio": [
                            { "id": 30216, "baseUrl": "https://cdn.example/64.m4s", "size": 100 },
                            { "id": 30232, "baseUrl": "https://cdn.example/132.m4s", "size": 200 },
                            { "id": 30280, "baseUrl": "https://cdn.example/192.m4s", "size": 300 }
                        ]
                    }
                }
            }"#
            .into(),
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints(base.clone(), base).unwrap());
        let api = BiliApi::new(client);

        let hires = api
            .resolve_audio_stream("BV1dash", "123", AudioQuality::HiRes)
            .await
            .unwrap();
        assert_eq!(hires.quality, AudioQuality::HiRes);
        assert_eq!(hires.quality_code, 30251);
        assert_eq!(hires.url, "https://cdn.example/hires.flac");
        assert_eq!(hires.backup_urls, vec!["https://cdn2.example/hires.flac"]);
        assert_eq!(hires.size_bytes, Some(999999));

        let dolby = api
            .resolve_audio_stream("BV1dash", "123", AudioQuality::Dolby)
            .await
            .unwrap();
        assert_eq!(dolby.quality, AudioQuality::Dolby);
        assert_eq!(dolby.quality_code, 30250);
        assert_eq!(dolby.url, "https://cdn.example/dolby.m4s");

        let std_192 = api
            .resolve_audio_stream("BV1dash", "123", AudioQuality::K192)
            .await
            .unwrap();
        assert_eq!(std_192.quality, AudioQuality::K192);
        assert_eq!(std_192.quality_code, 30280);
        assert_eq!(std_192.url, "https://cdn.example/192.m4s");

        let reqs = recorded.lock().unwrap().clone();
        assert!(reqs[0].request_line.contains("/x/player/playurl?"));
        assert!(reqs[0].request_line.contains("fnval=16"));
        assert!(reqs[0].request_line.contains("fourk=1"));
    }

    #[tokio::test]
    async fn resolve_audio_stream_returns_charge_only_preview_when_locked() {
        let (base, _) = spawn_mock_server(|req, _| {
            if req.request_line.contains("/x/player/playurl?") {
                MockResponse {
                    status: 200,
                    body: r#"{
                        "code": 0,
                        "data": {
                            "durl": [{ "url": "https://cdn.example/preview.mp4", "size": 1234 }]
                        }
                    }"#
                    .into(),
                }
            } else {
                MockResponse {
                    status: 200,
                    body: r#"{
                        "code": 0,
                        "data": {
                            "is_upower_exclusive": true,
                            "is_upower_play": false,
                            "elec_high_level": {
                                "title": "充电专属视频",
                                "sub_title": "试看中"
                            }
                        }
                    }"#
                    .into(),
                }
            }
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints(base.clone(), base).unwrap());
        let api = BiliApi::new(client);
        let err = api
            .resolve_audio_stream("BV1charge", "999", AudioQuality::K192)
            .await;
        assert!(matches!(err, Err(BiliError::ChargeOnlyPreview(_))));
    }

    #[tokio::test]
    async fn resolve_audio_stream_falls_back_to_single_durl_when_not_charge_locked() {
        let (base, _) = spawn_mock_server(|req, _| {
            if req.request_line.contains("/x/player/playurl?") {
                MockResponse {
                    status: 200,
                    body: r#"{
                        "code": 0,
                        "data": {
                            "durl": [{
                                "url": "https://cdn.example/fallback.mp4",
                                "backup_url": ["https://cdn2.example/fallback.mp4"],
                                "size": 4321
                            }]
                        }
                    }"#
                    .into(),
                }
            } else {
                MockResponse {
                    status: 200,
                    body: r#"{
                        "code": 0,
                        "data": {
                            "is_upower_exclusive": false,
                            "is_upower_play": false
                        }
                    }"#
                    .into(),
                }
            }
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints(base.clone(), base).unwrap());
        let api = BiliApi::new(client);
        let resolved = api
            .resolve_audio_stream("BV1old", "777", AudioQuality::K192)
            .await
            .unwrap();
        assert_eq!(resolved.url, "https://cdn.example/fallback.mp4");
        assert_eq!(resolved.backup_urls, vec!["https://cdn2.example/fallback.mp4"]);
        assert_eq!(resolved.size_bytes, Some(4321));
        assert_eq!(resolved.quality_code, 0);
    }

    #[tokio::test]
    async fn resolve_audio_stream_falls_back_to_lowest_when_only_higher_dash_exists() {
        let (base, _) = spawn_mock_server(|_, _| MockResponse {
            status: 200,
            body: r#"{
                "code": 0,
                "data": {
                    "dash": {
                        "audio": [
                            { "id": 30280, "baseUrl": "https://cdn.example/192.m4s", "size": 300 },
                            { "id": 30232, "baseUrl": "https://cdn.example/132.m4s", "size": 200 }
                        ]
                    }
                }
            }"#
            .into(),
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints(base.clone(), base).unwrap());
        let api = BiliApi::new(client);
        let picked = api
            .resolve_audio_stream("BV1high", "1", AudioQuality::K64)
            .await
            .unwrap();
        assert_eq!(picked.quality, AudioQuality::K132);
        assert_eq!(picked.quality_code, 30232);
    }

    #[tokio::test]
    async fn resolve_audio_stream_fetches_first_page_cid_when_cid_is_empty() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            if req.request_line.contains("/x/web-interface/view?bvid=BV1search") {
                MockResponse {
                    status: 200,
                    body: r#"{
                        "code": 0,
                        "data": {
                            "bvid": "BV1search",
                            "title": "From Search",
                            "duration": 180,
                            "owner": { "mid": 7, "name": "UP" },
                            "pages": [
                                { "page": 1, "cid": 888999, "part": "P1", "duration": 180 }
                            ]
                        }
                    }"#
                    .into(),
                }
            } else if req
                .request_line
                .contains("/x/player/playurl?bvid=BV1search&cid=888999&")
            {
                MockResponse {
                    status: 200,
                    body: r#"{
                        "code": 0,
                        "data": {
                            "dash": {
                                "audio": [
                                    { "id": 30280, "baseUrl": "https://cdn.example/search.m4s", "size": 500 }
                                ]
                            }
                        }
                    }"#
                    .into(),
                }
            } else {
                MockResponse {
                    status: 500,
                    body: format!("unexpected request: {}", req.request_line),
                }
            }
        })
        .await;

        let client = Arc::new(BiliClient::with_test_endpoints(base.clone(), base).unwrap());
        let api = BiliApi::new(client);
        let stream = api
            .resolve_audio_stream("BV1search", "", AudioQuality::K192)
            .await
            .unwrap();

        assert_eq!(stream.url, "https://cdn.example/search.m4s");
        assert_eq!(stream.quality, AudioQuality::K192);
        let reqs = recorded.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].request_line.contains("/x/web-interface/view?bvid=BV1search"));
        assert!(reqs[1].request_line.contains("cid=888999"));
    }

    #[test]
    fn extract_collections_from_view_parses_ugc_season_and_multip() {
        let data: Value = serde_json::json!({
            "bvid": "BV1season",
            "title": "主视频",
            "pic": "//i0.hdslb.com/cover.jpg",
            "owner": { "mid": 42, "name": "和你分享我的歌单" },
            "pages": [
                { "page": 1, "cid": 1001, "part": "第一首", "duration": 200 },
                { "page": 2, "cid": 1002, "part": "第二首", "duration": 210 }
            ],
            "ugc_season": {
                "id": 9988,
                "title": "华晨宇纯享合集",
                "cover": "//i0.hdslb.com/season.jpg",
                "sections": [
                    {
                        "episodes": [
                            {
                                "bvid": "BV1ep1",
                                "cid": 5001,
                                "title": "好想我回来啊",
                                "arc": { "duration": 306, "pic": "//i0.hdslb.com/ep1.jpg" }
                            },
                            {
                                "bvid": "BV1ep2",
                                "cid": 5002,
                                "title": "向阳而生",
                                "arc": { "duration": 346, "pic": "//i0.hdslb.com/ep2.jpg" }
                            }
                        ]
                    }
                ]
            }
        });

        let cols = extract_collections_from_view(&data, "BV1season");
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0].kind, CollectionKind::UgcSeason);
        assert_eq!(cols[0].id, "season:9988");
        assert_eq!(cols[0].title, "华晨宇纯享合集");
        assert_eq!(cols[0].owner.name, "和你分享我的歌单");
        assert_eq!(cols[0].tracks.len(), 2);
        assert_eq!(cols[0].tracks[0].title, "好想我回来啊");
        assert_eq!(cols[0].tracks[0].duration_secs, 306);

        assert_eq!(cols[1].kind, CollectionKind::MultiP);
        assert_eq!(cols[1].id, "multip:BV1season");
        assert_eq!(cols[1].tracks.len(), 2);
        assert_eq!(cols[1].tracks[1].title, "第二首");
    }

    #[test]
    fn prioritize_cdn_urls_promotes_upos_over_mcdn() {
        let (primary, backups) = prioritize_cdn_urls(
            "https://xy123x45x67x89xy.mcdn.bilivideo.cn:4483/v1/audio.m4s".into(),
            vec![
                "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/audio.m4s".into(),
                "https://upos-sz-mirrorhwb.bilivideo.com/upgcxcode/audio.m4s".into(),
                "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/audio.m4s".into(),
            ],
        );
        assert_eq!(
            primary,
            "https://upos-sz-mirrorcos.bilivideo.com/upgcxcode/audio.m4s"
        );
        assert_eq!(
            backups,
            vec![
                "https://upos-sz-mirrorhwb.bilivideo.com/upgcxcode/audio.m4s",
                "https://xy123x45x67x89xy.mcdn.bilivideo.cn:4483/v1/audio.m4s",
            ]
        );
    }
}

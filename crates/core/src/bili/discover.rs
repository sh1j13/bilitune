use serde_json::Value;

use crate::bili::api::{BiliApi, json_id_to_string, json_mid_to_option, normalize_cover_url, parse_duration_secs};
use crate::bili::client::BiliClient;
use crate::error::{BiliError, Result};
use crate::models::{Artist, FavFolder, Track, TrackId};

const MUSIC_RANKING_RID: &str = "1003";
const MUSIC_REGION_FEED_ID: &str = "1003";
const MUSIC_RANKING_LIMIT: usize = 30;
const COLLECTED_PAGE_SIZE: u32 = 20;
const MAX_COLLECTED_PAGES: u32 = 50;
const FAV_TYPE_SEASON: i64 = 21;
const FAV_ATTR_INVALID: i64 = 1;
const FAV_ATTR_DELETED: i64 = 9;
const REGION_FEED_EMPTY_CODE: &str = "code 62013:";
const MUSIC_TIDS: &[i64] = &[3, 28, 29, 30, 31, 59, 130, 193, 243, 244, 265, 266, 267];

impl BiliApi {
    /// Fetch the current copyright music hot song toplist, falling back to the
    /// music region ranking (capped at 30 tracks) when empty or unavailable.
    pub async fn fetch_toplist(&self) -> Result<Vec<Track>> {
        if let Ok(tracks) = self.fetch_copyright_toplist().await {
            if !tracks.is_empty() {
                return Ok(tracks);
            }
        }
        self.fetch_music_ranking(MUSIC_RANKING_LIMIT).await
    }

    async fn fetch_copyright_toplist(&self) -> Result<Vec<Track>> {
        let periods_json = self
            .client()
            .get_json(
                "/x/copyright-music-publicity/toplist/all_period",
                &[("list_type", "1")],
                false,
            )
            .await?;
        let periods_data = BiliClient::extract_data(periods_json)?;
        let Some(list_id) = pick_latest_toplist_id(&periods_data) else {
            return Ok(Vec::new());
        };
        let list_id_str = list_id.to_string();
        let detail_json = self
            .client()
            .get_json(
                "/x/copyright-music-publicity/toplist/music_list",
                &[("list_id", list_id_str.as_str())],
                false,
            )
            .await?;
        let detail_data = BiliClient::extract_data(detail_json)?;
        Ok(parse_toplist_tracks(&detail_data))
    }

    async fn fetch_music_ranking(&self, limit: usize) -> Result<Vec<Track>> {
        let json = self
            .client()
            .get_json(
                "/x/web-interface/ranking/v2",
                &[("rid", MUSIC_RANKING_RID), ("type", "all")],
                false,
            )
            .await?;
        let data = BiliClient::extract_data(json)?;
        let Some(items) = data.get("list").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        let mut tracks = Vec::with_capacity(items.len().min(limit));
        for item in items {
            if let Some(track) = parse_archive_card(item) {
                tracks.push(track);
                if tracks.len() >= limit {
                    break;
                }
            }
        }
        Ok(tracks)
    }

    /// Fetch the music region recommendation feed (`/x/web-interface/region/feed/rcmd`).
    ///
    /// Bilibili API code `62013` (no content for this page) is mapped to `Ok(vec![])`.
    pub async fn fetch_region_rcmd(&self, page: u32, count: u32) -> Result<Vec<Track>> {
        let display_id = page.max(1).to_string();
        let request_cnt = count.clamp(1, 20).to_string();
        let json = match self
            .client()
            .get_json(
                "/x/web-interface/region/feed/rcmd",
                &[
                    ("display_id", display_id.as_str()),
                    ("request_cnt", request_cnt.as_str()),
                    ("from_region", MUSIC_REGION_FEED_ID),
                    ("device", "web"),
                    ("plat", "30"),
                ],
                false,
            )
            .await
        {
            Ok(json) => json,
            Err(err) if is_empty_region_page_error(&err) => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let data = BiliClient::extract_data(json)?;
        let Some(archives) = data.get("archives").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        Ok(archives.iter().filter_map(parse_archive_card).collect())
    }

    /// Fetch related tracks for roaming playback (`/x/web-interface/archive/related`).
    ///
    /// Rejects an empty `bvid` with [`BiliError::InvalidArgument`]. When an item
    /// includes a `tid`, non-music categories are filtered out to match upstream.
    pub async fn fetch_related_tracks(&self, bvid: &str) -> Result<Vec<Track>> {
        let trimmed = bvid.trim();
        if trimmed.is_empty() {
            return Err(BiliError::InvalidArgument("bvid must not be empty".into()));
        }
        let json = self
            .client()
            .get_json(
                "/x/web-interface/archive/related",
                &[("bvid", trimmed)],
                false,
            )
            .await?;
        let data = BiliClient::extract_data(json)?;
        let Some(items) = data.as_array() else {
            return Ok(Vec::new());
        };
        let mut tracks = Vec::new();
        for item in items {
            if let Some(tid) = item.get("tid").and_then(Value::as_i64) {
                if !is_music_category(tid) {
                    continue;
                }
            }
            if let Some(track) = parse_archive_card(item) {
                tracks.push(track);
            }
        }
        Ok(tracks)
    }

    /// Fetch a user's created favorite folders and collected folders/seasons (read-only).
    pub async fn fetch_fav_folders(&self, uid: i64) -> Result<Vec<FavFolder>> {
        if uid <= 0 {
            return Err(BiliError::InvalidArgument("uid must be positive".into()));
        }
        let up_mid = uid.to_string();

        let created_json = self
            .client()
            .get_json(
                "/x/v3/fav/folder/created/list-all",
                &[("up_mid", up_mid.as_str())],
                false,
            )
            .await?;
        let created_data = BiliClient::extract_data(created_json)?;
        let mut folders = parse_created_folders(&created_data, uid);

        let page_size_str = COLLECTED_PAGE_SIZE.to_string();
        let mut raw_fetched = 0usize;
        for page in 1..=MAX_COLLECTED_PAGES {
            let page_str = page.to_string();
            let collected_json = match self
                .client()
                .get_json(
                    "/x/v3/fav/folder/collected/list",
                    &[
                        ("up_mid", up_mid.as_str()),
                        ("ps", page_size_str.as_str()),
                        ("pn", page_str.as_str()),
                        ("platform", "web"),
                    ],
                    false,
                )
                .await
            {
                Ok(json) => json,
                Err(_) => break,
            };
            let Ok(data) = BiliClient::extract_data(collected_json) else {
                break;
            };
            let Some(list) = data.get("list").and_then(Value::as_array) else {
                break;
            };
            if list.is_empty() {
                break;
            }
            for item in list {
                if let Some(folder) = parse_collected_folder(item) {
                    folders.push(folder);
                }
            }
            raw_fetched += list.len();
            if data.get("has_more").and_then(Value::as_bool) == Some(false) {
                break;
            }
            let total_count = json_i64(data.get("count")).unwrap_or(0);
            let reached_end = if total_count > 0 {
                raw_fetched >= total_count as usize
            } else {
                list.len() < COLLECTED_PAGE_SIZE as usize
            };
            if reached_end {
                break;
            }
        }

        Ok(folders)
    }

    /// Fetch a page of tracks from a favorite folder or collected season (read-only).
    ///
    /// Returns `(tracks, has_more)`.
    pub async fn fetch_fav_items(
        &self,
        folder: &FavFolder,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<Track>, bool)> {
        if folder.id <= 0 {
            return Err(BiliError::InvalidArgument(
                "folder id must be positive".into(),
            ));
        }
        let page = page.max(1);
        let page_size = page_size.max(1);
        let page_str = page.to_string();
        let page_size_str = page_size.to_string();

        if folder.is_season {
            if folder.mid <= 0 {
                return Err(BiliError::InvalidArgument(
                    "season folder mid must be positive".into(),
                ));
            }
            let mid_str = folder.mid.to_string();
            let season_id_str = folder.id.to_string();
            let json = self
                .client()
                .get_json(
                    "/x/polymer/web-space/seasons_archives_list",
                    &[
                        ("mid", mid_str.as_str()),
                        ("season_id", season_id_str.as_str()),
                        ("page_num", page_str.as_str()),
                        ("page_size", page_size_str.as_str()),
                    ],
                    false,
                )
                .await?;
            let data = BiliClient::extract_data(json)?;
            return Ok(parse_season_items(&data, folder.mid, page, page_size));
        }

        let media_id_str = folder.id.to_string();
        let json = self
            .client()
            .get_json(
                "/x/v3/fav/resource/list",
                &[
                    ("media_id", media_id_str.as_str()),
                    ("platform", "web"),
                    ("pn", page_str.as_str()),
                    ("ps", page_size_str.as_str()),
                ],
                false,
            )
            .await?;
        let data = BiliClient::extract_data(json)?;
        Ok(parse_fav_folder_items(&data))
    }
}

fn is_empty_region_page_error(err: &BiliError) -> bool {
    matches!(err, BiliError::Upstream(msg) if msg.starts_with(REGION_FEED_EMPTY_CODE))
}

fn is_music_category(tid: i64) -> bool {
    MUSIC_TIDS.contains(&tid)
}

fn pick_latest_toplist_id(data: &Value) -> Option<i64> {
    let list = data.get("list")?.as_object()?;
    let mut best: Option<(i64, i64)> = None;
    for per_year in list.values() {
        let Some(entries) = per_year.as_array() else {
            continue;
        };
        for entry in entries {
            let Some(publish_time) = json_i64(entry.get("publish_time")) else {
                continue;
            };
            let Some(list_id) = json_i64(entry.get("ID")).filter(|&id| id > 0) else {
                continue;
            };
            if best.is_none_or(|(best_ts, _)| publish_time > best_ts) {
                best = Some((publish_time, list_id));
            }
        }
    }
    best.map(|(_, id)| id)
}

fn parse_toplist_tracks(data: &Value) -> Vec<Track> {
    let Some(items) = data.get("list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ranked: Vec<(i64, Track)> = Vec::new();
    for item in items {
        let rank = json_i64(item.get("rank")).unwrap_or(0);
        if rank <= 0 {
            continue;
        }
        let bvid = trimmed_str(item.get("creation_bvid"));
        if bvid.is_empty() {
            continue;
        }
        let cid = normalize_cid(item.get("creation_first_cid"));
        let music_title = trimmed_str(item.get("music_title"));
        let title = if music_title.is_empty() {
            item.get("creation_title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            music_title.to_string()
        };
        let singer = trimmed_str(item.get("singer"));
        let artist = Artist {
            id: json_mid_to_option(item.get("creation_up")),
            name: if singer.is_empty() {
                item.get("creation_nickname")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            } else {
                singer.to_string()
            },
        };
        let duration_secs = parse_duration_secs(item.get("creation_duration"));
        let creation_cover = trimmed_str(item.get("creation_cover"));
        let raw_cover = if creation_cover.is_empty() {
            trimmed_str(item.get("mv_cover"))
        } else {
            creation_cover
        };
        let cover_url = normalize_cover_url(raw_cover);

        ranked.push((
            rank,
            Track {
                id: TrackId::new(bvid, cid),
                title,
                artist,
                duration_secs,
                cover_url,
                page_count: 1,
                part_title: None,
            },
        ));
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, track)| track).collect()
}

fn parse_archive_card(item: &Value) -> Option<Track> {
    let bvid = trimmed_str(item.get("bvid"));
    if bvid.is_empty() {
        return None;
    }
    let cid = normalize_cid(item.get("cid"));
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let artist = parse_card_artist(item);
    let duration_secs = parse_duration_secs(item.get("duration"));
    let raw_cover = item
        .get("pic")
        .or_else(|| item.get("cover"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let cover_url = normalize_cover_url(raw_cover);
    let page_count = parse_page_count(item.get("videos"));

    Some(Track {
        id: TrackId::new(bvid, cid),
        title,
        artist,
        duration_secs,
        cover_url,
        page_count,
        part_title: None,
    })
}

fn parse_card_artist(item: &Value) -> Artist {
    if let Some(owner) = item.get("owner").and_then(Value::as_object) {
        return Artist {
            id: json_mid_to_option(owner.get("mid")),
            name: owner
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };
    }
    if let Some(author) = item.get("author") {
        if let Some(author_obj) = author.as_object() {
            return Artist {
                id: json_mid_to_option(author_obj.get("mid")),
                name: author_obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            };
        }
        return Artist {
            id: json_mid_to_option(item.get("mid")),
            name: author.as_str().unwrap_or("").to_string(),
        };
    }
    Artist {
        id: json_mid_to_option(item.get("mid")),
        name: String::new(),
    }
}

fn parse_created_folders(data: &Value, default_mid: i64) -> Vec<FavFolder> {
    let Some(list) = data.get("list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut folders = Vec::with_capacity(list.len());
    for item in list {
        let Some(id) = json_i64(item.get("id")).filter(|&v| v > 0) else {
            continue;
        };
        let mid = json_i64(item.get("mid"))
            .filter(|&v| v > 0)
            .unwrap_or(default_mid);
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let media_count = json_u32(item.get("media_count"));
        folders.push(FavFolder {
            id,
            mid,
            title,
            media_count,
            is_season: false,
        });
    }
    folders
}

fn parse_collected_folder(item: &Value) -> Option<FavFolder> {
    let id = json_i64(item.get("id")).filter(|&v| v > 0)?;
    let mid = json_i64(item.get("mid")).unwrap_or(0);
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let media_count = json_u32(item.get("media_count"));
    let is_season = json_i64(item.get("type")) == Some(FAV_TYPE_SEASON);
    Some(FavFolder {
        id,
        mid,
        title,
        media_count,
        is_season,
    })
}

fn parse_fav_folder_items(data: &Value) -> (Vec<Track>, bool) {
    let has_more = data
        .get("has_more")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(medias) = data.get("medias").and_then(Value::as_array) else {
        return (Vec::new(), has_more);
    };
    let mut tracks = Vec::with_capacity(medias.len());
    for item in medias {
        let bvid = trimmed_str(item.get("bvid").or_else(|| item.get("bv_id")));
        let attr = json_i64(item.get("attr")).unwrap_or(0);
        let item_type = json_i64(item.get("type"));
        if bvid.is_empty()
            || attr == FAV_ATTR_INVALID
            || attr == FAV_ATTR_DELETED
            || item_type == Some(FAV_TYPE_SEASON)
        {
            continue;
        }
        let cid = normalize_cid(item.get("cid"));
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let raw_cover = item
            .get("cover")
            .or_else(|| item.get("pic"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let cover_url = normalize_cover_url(raw_cover);
        let duration_secs = parse_duration_secs(item.get("duration"));
        let upper = item.get("upper");
        let artist = Artist {
            id: json_mid_to_option(upper.and_then(|u| u.get("mid"))),
            name: upper
                .and_then(|u| u.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };
        let page_count = parse_page_count(item.get("page"));
        tracks.push(Track {
            id: TrackId::new(bvid, cid),
            title,
            artist,
            duration_secs,
            cover_url,
            page_count,
            part_title: None,
        });
    }
    (tracks, has_more)
}

fn parse_season_items(
    data: &Value,
    fallback_mid: i64,
    page: u32,
    page_size: u32,
) -> (Vec<Track>, bool) {
    let meta = data.get("meta");
    let page_info = data.get("page");
    let total = json_i64(meta.and_then(|m| m.get("total")))
        .or_else(|| json_i64(page_info.and_then(|p| p.get("total"))))
        .unwrap_or(0);
    let page_num = json_i64(page_info.and_then(|p| p.get("page_num")))
        .filter(|&v| v > 0)
        .map(|v| v as u64)
        .unwrap_or(u64::from(page));
    let resolved_page_size = json_i64(page_info.and_then(|p| p.get("page_size")))
        .filter(|&v| v > 0)
        .map(|v| v as u64)
        .unwrap_or(u64::from(page_size));
    let resolved_mid = json_i64(meta.and_then(|m| m.get("mid")))
        .filter(|&v| v > 0)
        .unwrap_or(fallback_mid);

    let Some(archives) = data.get("archives").and_then(Value::as_array) else {
        return (Vec::new(), false);
    };
    let mut tracks = Vec::with_capacity(archives.len());
    for item in archives {
        let bvid = trimmed_str(item.get("bvid"));
        let state = json_i64(item.get("state")).unwrap_or(0);
        if bvid.is_empty() || state == FAV_ATTR_DELETED || state < 0 {
            continue;
        }
        let cid = normalize_cid(item.get("cid"));
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let raw_cover = item
            .get("pic")
            .or_else(|| item.get("cover"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let cover_url = normalize_cover_url(raw_cover);
        let duration_secs = parse_duration_secs(item.get("duration"));
        let artist = Artist {
            id: (resolved_mid > 0).then(|| resolved_mid.to_string()),
            name: String::new(),
        };
        let page_count = parse_page_count(item.get("videos").or_else(|| item.get("page")));
        tracks.push(Track {
            id: TrackId::new(bvid, cid),
            title,
            artist,
            duration_secs,
            cover_url,
            page_count,
            part_title: None,
        });
    }

    let has_more = if total > 0 {
        page_num.saturating_mul(resolved_page_size) < total as u64
    } else {
        archives.len() >= resolved_page_size as usize
    };
    (tracks, has_more)
}

fn normalize_cid(value: Option<&Value>) -> String {
    let cid = json_id_to_string(value);
    if cid == "0" {
        String::new()
    } else {
        cid
    }
}

fn trimmed_str(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).map(str::trim).unwrap_or("")
}

fn json_i64(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn json_u32(value: Option<&Value>) -> u32 {
    json_i64(value)
        .filter(|&v| v >= 0)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

fn parse_page_count(value: Option<&Value>) -> u32 {
    json_i64(value)
        .filter(|&v| v > 0)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use serde_json::{json, Value};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::bili::client::BiliClient;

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
                    let request_line = header_text
                        .split("\r\n")
                        .next()
                        .unwrap_or_default()
                        .to_string();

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

    fn json_resp(value: Value) -> MockResponse {
        MockResponse {
            status: 200,
            body: value.to_string(),
        }
    }

    fn api_for(base: &str) -> BiliApi {
        let client = BiliClient::with_test_endpoints(base.to_string(), base.to_string()).unwrap();
        BiliApi::new(Arc::new(client))
    }

    #[tokio::test]
    async fn fetch_toplist_picks_latest_publish_time_and_sorts_by_rank() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .contains("/x/copyright-music-publicity/toplist/all_period")
            {
                json_resp(json!({
                    "code": 0,
                    "data": {
                        "list": {
                            "2026": [
                                { "ID": 300, "publish_time": 1700000000 },
                                { "ID": 305, "publish_time": 1750000000 }
                            ],
                            "2025": [
                                { "ID": 250, "publish_time": 1650000000 }
                            ]
                        }
                    }
                }))
            } else if req
                .request_line
                .contains("/x/copyright-music-publicity/toplist/music_list")
            {
                assert!(
                    req.request_line.contains("list_id=305"),
                    "unexpected query: {}",
                    req.request_line
                );
                json_resp(json!({
                    "code": 0,
                    "data": {
                        "list": [
                            {
                                "rank": 2,
                                "music_title": "Song Two Label",
                                "singer": "Label Singer",
                                "mv_cover": "//i0.hdslb.com/mv2.jpg",
                                "creation_bvid": "BV1rank2",
                                "creation_first_cid": 0,
                                "creation_title": "Video Two",
                                "creation_nickname": "Creator Two",
                                "creation_up": 202,
                                "creation_cover": "//i0.hdslb.com/c2.jpg",
                                "creation_duration": 210
                            },
                            {
                                "rank": 0,
                                "creation_bvid": "BV1skiprank0",
                                "creation_title": "Ignored Rank 0"
                            },
                            {
                                "rank": 3,
                                "creation_bvid": "",
                                "creation_title": "Unplayable Empty Bvid"
                            },
                            {
                                "rank": 1,
                                "music_title": "Song One Label",
                                "creation_bvid": "BV1rank1",
                                "creation_first_cid": 111222,
                                "creation_title": "Video One",
                                "creation_nickname": "Creator One",
                                "creation_up": 101,
                                "creation_cover": "https://i0.hdslb.com/c1.jpg",
                                "creation_duration": 180
                            }
                        ]
                    }
                }))
            } else {
                panic!("unexpected path: {}", req.request_line);
            }
        })
        .await;

        let api = api_for(&base);
        let tracks = api.fetch_toplist().await.unwrap();
        assert_eq!(tracks.len(), 2);

        assert_eq!(tracks[0].id.bvid, "BV1rank1");
        assert_eq!(tracks[0].id.cid, "111222");
        assert_eq!(tracks[0].title, "Song One Label");
        assert_eq!(tracks[0].artist.id.as_deref(), Some("101"));
        assert_eq!(tracks[0].artist.name, "Creator One");
        assert_eq!(tracks[0].cover_url, "https://i0.hdslb.com/c1.jpg");
        assert_eq!(tracks[0].duration_secs, 180);

        assert_eq!(tracks[1].id.bvid, "BV1rank2");
        assert_eq!(tracks[1].id.cid, "");
        assert_eq!(tracks[1].title, "Song Two Label");
        assert_eq!(tracks[1].artist.id.as_deref(), Some("202"));
        assert_eq!(tracks[1].artist.name, "Label Singer");
        assert_eq!(tracks[1].cover_url, "https://i0.hdslb.com/c2.jpg");
        assert_eq!(tracks[1].duration_secs, 210);

        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].request_line.contains("list_type=1"));
    }

    #[tokio::test]
    async fn fetch_toplist_falls_back_to_ranking_v2_capped_at_30() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .contains("/x/copyright-music-publicity/toplist/all_period")
            {
                json_resp(json!({ "code": -404, "message": "not found" }))
            } else if req.request_line.contains("/x/web-interface/ranking/v2") {
                assert!(req.request_line.contains("rid=1003"));
                assert!(req.request_line.contains("type=all"));
                let mut items = vec![json!({
                    "bvid": "",
                    "cid": 1,
                    "title": "Skip empty bvid"
                })];
                for i in 0..35 {
                    items.push(json!({
                        "bvid": format!("BV1rank{i:02}"),
                        "cid": if i == 0 { 0 } else { 1000 + i },
                        "title": format!("Rank {i}"),
                        "owner": { "mid": 500 + i, "name": format!("Up{i}") },
                        "pic": "//i0.hdslb.com/r.jpg",
                        "duration": 150 + i
                    }));
                }
                json_resp(json!({
                    "code": 0,
                    "data": { "list": items }
                }))
            } else {
                panic!("unexpected path: {}", req.request_line);
            }
        })
        .await;

        let api = api_for(&base);
        let tracks = api.fetch_toplist().await.unwrap();
        assert_eq!(tracks.len(), 30);
        assert_eq!(tracks[0].id.bvid, "BV1rank00");
        assert_eq!(tracks[0].id.cid, "");
        assert_eq!(tracks[0].cover_url, "https://i0.hdslb.com/r.jpg");
        assert_eq!(tracks[1].id.bvid, "BV1rank01");
        assert_eq!(tracks[1].id.cid, "1001");
        assert_eq!(tracks[1].artist.id.as_deref(), Some("501"));
        assert_eq!(tracks[1].artist.name, "Up1");
        assert_eq!(tracks[29].id.bvid, "BV1rank29");

        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 2);
    }

    #[tokio::test]
    async fn fetch_toplist_falls_back_when_music_list_empty() {
        let (base, _) = spawn_mock_server(|req, _| {
            if req.request_line.contains("toplist/all_period") {
                json_resp(json!({
                    "code": 0,
                    "data": {
                        "list": {
                            "2026": [{ "ID": 9, "publish_time": 1700000000 }]
                        }
                    }
                }))
            } else if req.request_line.contains("toplist/music_list") {
                json_resp(json!({
                    "code": 0,
                    "data": { "list": [] }
                }))
            } else if req.request_line.contains("/x/web-interface/ranking/v2") {
                json_resp(json!({
                    "code": 0,
                    "data": {
                        "list": [{
                            "bvid": "BV1fallback",
                            "cid": 55,
                            "title": "Fallback Song",
                            "owner": { "mid": 7, "name": "Up7" },
                            "pic": "https://i0.hdslb.com/f.jpg",
                            "duration": 200
                        }]
                    }
                }))
            } else {
                panic!("unexpected path: {}", req.request_line);
            }
        })
        .await;

        let api = api_for(&base);
        let tracks = api.fetch_toplist().await.unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id.bvid, "BV1fallback");
    }

    #[tokio::test]
    async fn fetch_region_rcmd_clamps_params_parses_author_shapes_and_normalizes_cid() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            assert!(req.request_line.contains("/x/web-interface/region/feed/rcmd"));
            assert!(req.request_line.contains("display_id=1"));
            assert!(req.request_line.contains("request_cnt=20"));
            assert!(req.request_line.contains("from_region=1003"));
            assert!(req.request_line.contains("device=web"));
            assert!(req.request_line.contains("plat=30"));
            json_resp(json!({
                "code": 0,
                "data": {
                    "archives": [
                        {
                            "bvid": "BV1rcmd1",
                            "cid": "0",
                            "title": "Region One",
                            "author": { "mid": 42, "name": "AuthorObj" },
                            "pic": "//i0.hdslb.com/a1.jpg",
                            "duration": 185
                        },
                        {
                            "bvid": "BV1rcmd2",
                            "cid": 999,
                            "title": "Region Two",
                            "author": "AuthorStr",
                            "mid": 77,
                            "cover": "//i0.hdslb.com/a2.jpg",
                            "duration": 205
                        },
                        {
                            "bvid": "",
                            "title": "Missing Bvid"
                        }
                    ]
                }
            }))
        })
        .await;

        let api = api_for(&base);
        let tracks = api.fetch_region_rcmd(0, 99).await.unwrap();
        assert_eq!(tracks.len(), 2);

        assert_eq!(tracks[0].id.bvid, "BV1rcmd1");
        assert_eq!(tracks[0].id.cid, "");
        assert_eq!(tracks[0].artist.id.as_deref(), Some("42"));
        assert_eq!(tracks[0].artist.name, "AuthorObj");
        assert_eq!(tracks[0].cover_url, "https://i0.hdslb.com/a1.jpg");
        assert_eq!(tracks[0].duration_secs, 185);

        assert_eq!(tracks[1].id.bvid, "BV1rcmd2");
        assert_eq!(tracks[1].id.cid, "999");
        assert_eq!(tracks[1].artist.id.as_deref(), Some("77"));
        assert_eq!(tracks[1].artist.name, "AuthorStr");
        assert_eq!(tracks[1].cover_url, "https://i0.hdslb.com/a2.jpg");
        assert_eq!(tracks[1].duration_secs, 205);

        assert_eq!(recorded.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn fetch_region_rcmd_maps_code_62013_to_empty_ok() {
        let (base, _) = spawn_mock_server(|_, _| {
            json_resp(json!({ "code": 62013, "message": "暂无内容", "data": null }))
        })
        .await;

        let api = api_for(&base);
        let tracks = api.fetch_region_rcmd(3, 10).await.unwrap();
        assert!(tracks.is_empty());
    }

    #[tokio::test]
    async fn fetch_region_rcmd_propagates_other_errors() {
        let (base, _) = spawn_mock_server(|_, _| {
            json_resp(json!({ "code": -101, "message": "账号未登录" }))
        })
        .await;

        let api = api_for(&base);
        let err = api.fetch_region_rcmd(1, 10).await.unwrap_err();
        assert!(matches!(err, BiliError::NotAuthenticated(_)));
    }

    #[tokio::test]
    async fn fetch_related_tracks_validates_bvid_and_filters_non_music_tid() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            assert!(req.request_line.contains("/x/web-interface/archive/related"));
            assert!(req.request_line.contains("bvid=BV1seed"));
            json_resp(json!({
                "code": 0,
                "data": [
                    {
                        "bvid": "BV1music",
                        "cid": 0,
                        "tid": 3,
                        "title": "Music Track",
                        "owner": { "mid": 11, "name": "Musician" },
                        "pic": "//i0.hdslb.com/m.jpg",
                        "duration": 222
                    },
                    {
                        "bvid": "BV1gaming",
                        "cid": 123,
                        "tid": 17,
                        "title": "Gaming Track",
                        "owner": { "mid": 22, "name": "Gamer" },
                        "duration": 600
                    },
                    {
                        "bvid": "BV1vocaloid",
                        "cid": 456,
                        "tid": 30,
                        "title": "Vocaloid Track",
                        "owner": { "mid": 33, "name": "Producer" },
                        "duration": 190
                    },
                    {
                        "bvid": "BV1notid",
                        "cid": 789,
                        "title": "No Tid Track",
                        "owner": { "mid": 44, "name": "UnknownTid" },
                        "duration": 120
                    },
                    {
                        "bvid": "",
                        "tid": 3,
                        "title": "Empty Bvid"
                    }
                ]
            }))
        })
        .await;

        let api = api_for(&base);
        let err = api.fetch_related_tracks("   ").await.unwrap_err();
        assert!(matches!(err, BiliError::InvalidArgument(_)));
        assert_eq!(recorded.lock().unwrap().len(), 0);

        let tracks = api.fetch_related_tracks("BV1seed").await.unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].id.bvid, "BV1music");
        assert_eq!(tracks[0].id.cid, "");
        assert_eq!(tracks[0].cover_url, "https://i0.hdslb.com/m.jpg");
        assert_eq!(tracks[1].id.bvid, "BV1vocaloid");
        assert_eq!(tracks[1].id.cid, "456");
        assert_eq!(tracks[2].id.bvid, "BV1notid");
    }

    #[tokio::test]
    async fn fetch_fav_folders_loads_created_and_paginated_collected_with_season_flag() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            if req
                .request_line
                .contains("/x/v3/fav/folder/created/list-all")
            {
                assert!(req.request_line.contains("up_mid=12345"));
                json_resp(json!({
                    "code": 0,
                    "data": {
                        "list": [
                            { "id": 1001, "mid": 12345, "title": "My Created", "media_count": 12 }
                        ]
                    }
                }))
            } else if req
                .request_line
                .contains("/x/v3/fav/folder/collected/list")
            {
                assert!(req.request_line.contains("up_mid=12345"));
                assert!(req.request_line.contains("platform=web"));
                assert!(req.request_line.contains("ps=20"));
                if req.request_line.contains("pn=1") {
                    let mut list = Vec::new();
                    for i in 0..20 {
                        list.push(json!({
                            "id": 2000 + i,
                            "mid": 900 + i,
                            "title": format!("Collected {i}"),
                            "media_count": i + 1,
                            "type": if i == 0 { 21 } else { 11 }
                        }));
                    }
                    json_resp(json!({
                        "code": 0,
                        "data": { "count": 21, "list": list }
                    }))
                } else if req.request_line.contains("pn=2") {
                    json_resp(json!({
                        "code": 0,
                        "data": {
                            "count": 21,
                            "list": [
                                {
                                    "id": 3001,
                                    "mid": 777,
                                    "title": "Followed Season",
                                    "media_count": 8,
                                    "type": 21
                                }
                            ]
                        }
                    }))
                } else {
                    panic!("unexpected page: {}", req.request_line);
                }
            } else {
                panic!("unexpected path: {}", req.request_line);
            }
        })
        .await;

        let api = api_for(&base);
        let err = api.fetch_fav_folders(0).await.unwrap_err();
        assert!(matches!(err, BiliError::InvalidArgument(_)));

        let folders = api.fetch_fav_folders(12345).await.unwrap();
        assert_eq!(folders.len(), 22);
        assert_eq!(folders[0].id, 1001);
        assert_eq!(folders[0].mid, 12345);
        assert!(!folders[0].is_season);

        assert_eq!(folders[1].id, 2000);
        assert_eq!(folders[1].mid, 900);
        assert!(folders[1].is_season);

        assert_eq!(folders[2].id, 2001);
        assert!(!folders[2].is_season);

        assert_eq!(folders[21].id, 3001);
        assert_eq!(folders[21].mid, 777);
        assert!(folders[21].is_season);

        assert_eq!(recorded.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn fetch_fav_items_dispatches_folder_and_filters_invalid_entries() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            assert!(req.request_line.contains("/x/v3/fav/resource/list"));
            assert!(req.request_line.contains("media_id=101"));
            assert!(req.request_line.contains("platform=web"));
            assert!(req.request_line.contains("pn=2"));
            assert!(req.request_line.contains("ps=20"));
            json_resp(json!({
                "code": 0,
                "data": {
                    "has_more": true,
                    "medias": [
                        {
                            "id": 1,
                            "type": 2,
                            "attr": 0,
                            "bvid": "BV1okvideo",
                            "cid": 0,
                            "title": "Valid Video",
                            "cover": "//i0.hdslb.com/v1.jpg",
                            "duration": 180,
                            "page": 2,
                            "upper": { "mid": 55, "name": "UpVideo" }
                        },
                        {
                            "id": 2,
                            "type": 2,
                            "attr": 9,
                            "bvid": "BV1deleted",
                            "title": "Deleted Video"
                        },
                        {
                            "id": 3,
                            "type": 2,
                            "attr": 1,
                            "bvid": "BV1private",
                            "title": "Private Video"
                        },
                        {
                            "id": 4,
                            "type": 2,
                            "attr": 0,
                            "bvid": "",
                            "title": "Empty Bvid"
                        },
                        {
                            "id": 5,
                            "type": 12,
                            "attr": 0,
                            "bv_id": "BV1okaudio",
                            "title": "Valid Audio",
                            "cover": "https://i0.hdslb.com/a1.jpg",
                            "duration": 240,
                            "upper": { "mid": 66, "name": "UpAudio" }
                        },
                        {
                            "id": 6,
                            "type": 21,
                            "attr": 0,
                            "bvid": "BV1nestedseason",
                            "title": "Nested Season"
                        }
                    ]
                }
            }))
        })
        .await;

        let api = api_for(&base);
        let folder = FavFolder {
            id: 101,
            mid: 10,
            title: "Folder".into(),
            media_count: 25,
            is_season: false,
        };
        let (tracks, has_more) = api.fetch_fav_items(&folder, 2, 20).await.unwrap();
        assert!(has_more);
        assert_eq!(tracks.len(), 2);

        assert_eq!(tracks[0].id.bvid, "BV1okvideo");
        assert_eq!(tracks[0].id.cid, "");
        assert_eq!(tracks[0].cover_url, "https://i0.hdslb.com/v1.jpg");
        assert_eq!(tracks[0].page_count, 2);
        assert_eq!(tracks[0].artist.id.as_deref(), Some("55"));
        assert_eq!(tracks[0].artist.name, "UpVideo");

        assert_eq!(tracks[1].id.bvid, "BV1okaudio");
        assert_eq!(tracks[1].duration_secs, 240);
        assert_eq!(tracks[1].artist.id.as_deref(), Some("66"));
        assert_eq!(tracks[1].artist.name, "UpAudio");

        assert_eq!(recorded.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn fetch_fav_items_dispatches_season_and_computes_has_more() {
        let (base, recorded) = spawn_mock_server(|req, _| {
            assert!(
                req.request_line
                    .contains("/x/polymer/web-space/seasons_archives_list")
            );
            assert!(req.request_line.contains("mid=42"));
            assert!(req.request_line.contains("season_id=888"));
            assert!(req.request_line.contains("page_size=2"));
            if req.request_line.contains("page_num=1") {
                json_resp(json!({
                    "code": 0,
                    "data": {
                        "meta": { "mid": 42, "total": 3, "name": "Season Name" },
                        "page": { "page_num": 1, "page_size": 2, "total": 3 },
                        "archives": [
                            {
                                "aid": 1,
                                "bvid": "BV1s1",
                                "cid": 0,
                                "title": "Season Ep 1",
                                "pic": "//i0.hdslb.com/s1.jpg",
                                "duration": 100,
                                "state": 0
                            },
                            {
                                "aid": 2,
                                "bvid": "BV1s2",
                                "cid": 444,
                                "title": "Season Ep 2",
                                "pic": "https://i0.hdslb.com/s2.jpg",
                                "duration": 200,
                                "state": 9
                            }
                        ]
                    }
                }))
            } else if req.request_line.contains("page_num=2") {
                json_resp(json!({
                    "code": 0,
                    "data": {
                        "meta": { "mid": 42, "total": 3 },
                        "page": { "page_num": 2, "page_size": 2, "total": 3 },
                        "archives": [
                            {
                                "aid": 3,
                                "bvid": "BV1s3",
                                "cid": 555,
                                "title": "Season Ep 3",
                                "pic": "https://i0.hdslb.com/s3.jpg",
                                "duration": 300,
                                "state": 0
                            }
                        ]
                    }
                }))
            } else {
                panic!("unexpected page: {}", req.request_line);
            }
        })
        .await;

        let api = api_for(&base);
        let bad_id = FavFolder {
            id: 0,
            mid: 42,
            title: "Bad".into(),
            media_count: 0,
            is_season: false,
        };
        assert!(matches!(
            api.fetch_fav_items(&bad_id, 1, 20).await,
            Err(BiliError::InvalidArgument(_))
        ));
        let bad_mid = FavFolder {
            id: 888,
            mid: 0,
            title: "Bad Season".into(),
            media_count: 0,
            is_season: true,
        };
        assert!(matches!(
            api.fetch_fav_items(&bad_mid, 1, 20).await,
            Err(BiliError::InvalidArgument(_))
        ));

        let season = FavFolder {
            id: 888,
            mid: 42,
            title: "Season".into(),
            media_count: 3,
            is_season: true,
        };
        let (page1, more1) = api.fetch_fav_items(&season, 1, 2).await.unwrap();
        assert!(more1);
        assert_eq!(page1.len(), 1);
        assert_eq!(page1[0].id.bvid, "BV1s1");
        assert_eq!(page1[0].id.cid, "");
        assert_eq!(page1[0].cover_url, "https://i0.hdslb.com/s1.jpg");
        assert_eq!(page1[0].artist.id.as_deref(), Some("42"));

        let (page2, more2) = api.fetch_fav_items(&season, 2, 2).await.unwrap();
        assert!(!more2);
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].id.bvid, "BV1s3");
        assert_eq!(page2[0].id.cid, "555");

        assert_eq!(recorded.lock().unwrap().len(), 2);
    }
}

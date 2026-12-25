use std::sync::Arc;

use bilimusic_core::config::AppConfig;
use bilimusic_core::error::{BiliError, Result};
use bilimusic_core::models::{
    AuthStatus, BiliCollection, FavFolder, PageInfo, PlayMode, QrPollStatus, Track,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, mpsc, watch};
use zbus::fdo;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use crate::dbus::PROTOCOL_VERSION;
use crate::player::{
    AuthService, MAX_SEARCH_PAGE_SIZE, MIN_SEARCH_PAGE_SIZE, PlayerService, SmsAuthProvider,
    StreamResolver,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoDetails {
    pub track: Track,
    pub pages: Vec<PageInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavItemsPage {
    pub items: Vec<Track>,
    pub has_more: bool,
}

pub fn map_bili_error(err: BiliError) -> fdo::Error {
    match err {
        BiliError::InvalidArgument(msg) => {
            fdo::Error::InvalidArgs(format!("InvalidArgument: {msg}"))
        }
        BiliError::NotFound(msg) => fdo::Error::Failed(format!("NotFound: {msg}")),
        BiliError::NotAuthenticated(msg) => {
            fdo::Error::Failed(format!("NotAuthenticated: {msg}"))
        }
        BiliError::PermissionDenied(msg)
        | BiliError::RiskControl(msg)
        | BiliError::ChargeOnlyPreview(msg) => {
            fdo::Error::AccessDenied(format!("PermissionDenied: {msg}"))
        }
        BiliError::Busy(msg) => fdo::Error::Failed(format!("Busy: {msg}")),
        BiliError::Network(msg) => fdo::Error::Failed(format!("NetworkError: {msg}")),
        BiliError::Upstream(msg) => fdo::Error::Failed(format!("UpstreamError: {msg}")),
        BiliError::Playback(msg) => fdo::Error::Failed(format!("PlaybackError: {msg}")),
        BiliError::Keyring(msg) => fdo::Error::Failed(format!("InternalError: keyring: {msg}")),
        BiliError::Config(msg) => fdo::Error::Failed(format!("InternalError: config: {msg}")),
        BiliError::Io(msg) => fdo::Error::Failed(format!("InternalError: io: {msg}")),
        BiliError::Internal(msg) => fdo::Error::Failed(format!("InternalError: {msg}")),
    }
}

pub fn parse_play_mode(raw: &str) -> Result<PlayMode> {
    match raw {
        "sequential" => Ok(PlayMode::Sequential),
        "loop_all" => Ok(PlayMode::LoopAll),
        "loop_one" => Ok(PlayMode::LoopOne),
        "shuffle" => Ok(PlayMode::Shuffle),
        other => Err(BiliError::InvalidArgument(format!(
            "unknown play mode: {other}"
        ))),
    }
}

pub(crate) fn to_json<T: Serialize + ?Sized>(value: &T) -> fdo::Result<String> {
    serde_json::to_string(value)
        .map_err(|err| fdo::Error::Failed(format!("InternalError: serialization failed: {err}")))
}

fn from_json<T: DeserializeOwned>(raw: &str, label: &str) -> fdo::Result<T> {
    serde_json::from_str(raw)
        .map_err(|err| fdo::Error::InvalidArgs(format!("InvalidArgument: invalid {label}: {err}")))
}

fn caller_unique_name(header: &Header<'_>) -> fdo::Result<String> {
    header
        .sender()
        .map(|s| s.as_str().to_string())
        .ok_or_else(|| fdo::Error::InvalidArgs("InvalidArgument: missing D-Bus sender".into()))
}

pub struct Control1 {
    player: Arc<Mutex<PlayerService>>,
    resolver: Arc<dyn StreamResolver>,
    auth: Arc<dyn AuthService>,
    sms_auth: Arc<dyn SmsAuthProvider>,
    shutdown_tx: watch::Sender<bool>,
    seeked_tx: mpsc::UnboundedSender<i64>,
}

impl Control1 {
    pub fn new(
        player: Arc<Mutex<PlayerService>>,
        resolver: Arc<dyn StreamResolver>,
        auth: Arc<dyn AuthService>,
        sms_auth: Arc<dyn SmsAuthProvider>,
        shutdown_tx: watch::Sender<bool>,
        seeked_tx: mpsc::UnboundedSender<i64>,
    ) -> Self {
        Self {
            player,
            resolver,
            auth,
            sms_auth,
            shutdown_tx,
            seeked_tx,
        }
    }
}

#[zbus::interface(name = "io.github.bilimusic.Control1")]
impl Control1 {
    fn get_protocol_version(&self) -> u32 {
        PROTOCOL_VERSION
    }

    async fn register_client(
        &self,
        multi: bool,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        let sender = caller_unique_name(&header)?;
        self.player.lock().await.register_client(&sender, multi);
        Ok(())
    }

    async fn unregister_client(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let sender = caller_unique_name(&header)?;
        self.player.lock().await.unregister_client(&sender);
        Ok(())
    }

    async fn set_visualizer_active(
        &self,
        active: bool,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        let sender = caller_unique_name(&header)?;
        self.player
            .lock()
            .await
            .set_client_visualizer(&sender, active);
        Ok(())
    }

    async fn get_state(&self) -> fdo::Result<String> {
        let state = self.player.lock().await.state();
        to_json(&state)
    }

    async fn get_queue(&self) -> fdo::Result<String> {
        let queue = self.player.lock().await.queue();
        to_json(&queue)
    }

    async fn get_config(&self) -> fdo::Result<String> {
        let player = self.player.lock().await;
        to_json(player.config())
    }

    async fn update_config(&self, config_json: &str) -> fdo::Result<()> {
        let config: AppConfig = from_json(config_json, "AppConfig")?;
        self.player
            .lock()
            .await
            .update_config(config)
            .map_err(map_bili_error)
    }

    async fn play_track(&self, track_json: &str) -> fdo::Result<()> {
        let track: Track = from_json(track_json, "Track")?;
        self.player
            .lock()
            .await
            .play_track(track)
            .await
            .map_err(map_bili_error)
    }

    async fn play_tracks(&self, tracks_json: &str, start_index: u32) -> fdo::Result<()> {
        let tracks: Vec<Track> = from_json(tracks_json, "Vec<Track>")?;
        self.player
            .lock()
            .await
            .play_tracks(tracks, start_index as usize)
            .await
            .map_err(map_bili_error)
    }

    async fn play_pause(&self) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .play_pause()
            .await
            .map_err(map_bili_error)
    }

    async fn next(&self) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .next()
            .await
            .map_err(map_bili_error)
    }

    async fn previous(&self) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .previous()
            .await
            .map_err(map_bili_error)
    }

    async fn seek(&self, position_ms: u64) -> fdo::Result<()> {
        let clamped_ms = {
            let mut player = self.player.lock().await;
            let duration_ms = player.state().duration_ms;
            player.seek(position_ms).map_err(map_bili_error)?;
            if duration_ms > 0 {
                position_ms.min(duration_ms)
            } else {
                position_ms
            }
        };
        let pos_us = i64::try_from(clamped_ms.saturating_mul(1000)).unwrap_or(i64::MAX);
        let _ = self.seeked_tx.send(pos_us);
        Ok(())
    }

    async fn set_volume(&self, volume: f64) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .set_volume(volume)
            .map_err(map_bili_error)
    }

    async fn set_play_mode(&self, mode: &str) -> fdo::Result<()> {
        let parsed = parse_play_mode(mode).map_err(map_bili_error)?;
        self.player.lock().await.set_play_mode(parsed);
        Ok(())
    }

    async fn enqueue(&self, track_json: &str) -> fdo::Result<u32> {
        let track: Track = from_json(track_json, "Track")?;
        let index = self.player.lock().await.enqueue(track);
        u32::try_from(index)
            .map_err(|_| fdo::Error::Failed("InternalError: queue index overflow".into()))
    }

    async fn remove_from_queue(&self, index: u32) -> fdo::Result<String> {
        let removed = self
            .player
            .lock()
            .await
            .remove_from_queue(index as usize)
            .map_err(map_bili_error)?;
        to_json(&removed)
    }

    async fn move_queue_item(&self, from: u32, to: u32) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .move_queue_item(from as usize, to as usize)
            .map_err(map_bili_error)
    }

    async fn clear_queue(&self) -> fdo::Result<()> {
        self.player.lock().await.clear_queue();
        Ok(())
    }

    async fn search(&self, keyword: &str, page: u32, page_size: u32) -> fdo::Result<String> {
        let limit = page_size.clamp(MIN_SEARCH_PAGE_SIZE, MAX_SEARCH_PAGE_SIZE) as usize;
        let mut results = self
            .resolver
            .search(keyword, page.max(1))
            .await
            .map_err(map_bili_error)?;
        results.truncate(limit);
        to_json(&results)
    }

    async fn search_collections(&self, keyword: &str, page: u32) -> fdo::Result<String> {
        let collections = self
            .resolver
            .search_collections(keyword, page.max(1))
            .await
            .map_err(map_bili_error)?;
        to_json(&collections)
    }

    async fn get_video_details(&self, bvid: &str) -> fdo::Result<String> {
        let (track, pages) = self
            .resolver
            .video_details(bvid)
            .await
            .map_err(map_bili_error)?;
        to_json(&VideoDetails { track, pages })
    }

    async fn get_toplist(&self) -> fdo::Result<String> {
        let tracks = self.resolver.fetch_toplist().await.map_err(map_bili_error)?;
        to_json(&tracks)
    }

    async fn get_region_rcmd(&self, page: u32, count: u32) -> fdo::Result<String> {
        let tracks = self
            .resolver
            .fetch_region_rcmd(page, count)
            .await
            .map_err(map_bili_error)?;
        to_json(&tracks)
    }

    async fn get_fav_folders(&self) -> fdo::Result<String> {
        let uid = self.player.lock().await.fav_uid().map_err(map_bili_error)?;
        let folders = self
            .resolver
            .fetch_fav_folders(uid)
            .await
            .map_err(map_bili_error)?;
        to_json(&folders)
    }

    async fn get_fav_items(
        &self,
        folder_json: &str,
        page: u32,
        page_size: u32,
    ) -> fdo::Result<String> {
        let folder: FavFolder = from_json(folder_json, "FavFolder")?;
        let (items, has_more) = self
            .resolver
            .fetch_fav_items(&folder, page, page_size)
            .await
            .map_err(map_bili_error)?;
        to_json(&FavItemsPage { items, has_more })
    }

    async fn start_roam(&self, seed_bvid: &str) -> fdo::Result<String> {
        let seed = self
            .player
            .lock()
            .await
            .resolve_roam_seed(seed_bvid)
            .map_err(map_bili_error)?;
        let related = self
            .resolver
            .fetch_related_tracks(&seed)
            .await
            .map_err(map_bili_error)?;
        let added = self
            .player
            .lock()
            .await
            .apply_roam_tracks(&seed, related)
            .await
            .map_err(map_bili_error)?;
        to_json(&added)
    }

    async fn list_playlists(&self) -> fdo::Result<String> {
        let playlists = self
            .player
            .lock()
            .await
            .list_playlists()
            .map_err(map_bili_error)?;
        to_json(&playlists)
    }

    async fn create_playlist(&self, name: &str) -> fdo::Result<String> {
        let playlist = self
            .player
            .lock()
            .await
            .create_playlist(name)
            .map_err(map_bili_error)?;
        to_json(&playlist)
    }

    async fn delete_playlist(&self, playlist_id: i64) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .delete_playlist(playlist_id)
            .map_err(map_bili_error)
    }

    async fn rename_playlist(&self, playlist_id: i64, new_name: &str) -> fdo::Result<String> {
        let playlist = self
            .player
            .lock()
            .await
            .rename_playlist(playlist_id, new_name)
            .map_err(map_bili_error)?;
        to_json(&playlist)
    }

    async fn move_track_between_playlists(
        &self,
        from_playlist_id: i64,
        to_playlist_id: i64,
        track_json: &str,
    ) -> fdo::Result<bool> {
        let track: Track = from_json(track_json, "Track")?;
        self.player
            .lock()
            .await
            .move_track_between_playlists(from_playlist_id, to_playlist_id, &track)
            .map_err(map_bili_error)
    }

    async fn list_saved_collections(&self) -> fdo::Result<String> {
        let cols = self
            .player
            .lock()
            .await
            .list_saved_collections()
            .map_err(map_bili_error)?;
        to_json(&cols)
    }

    async fn toggle_saved_collection(&self, collection_json: &str) -> fdo::Result<bool> {
        let col: BiliCollection = from_json(collection_json, "BiliCollection")?;
        self.player
            .lock()
            .await
            .toggle_saved_collection(&col)
            .map_err(map_bili_error)
    }

    async fn remove_saved_collection(&self, collection_id: &str) -> fdo::Result<bool> {
        self.player
            .lock()
            .await
            .remove_saved_collection(collection_id)
            .map_err(map_bili_error)
    }

    async fn get_playlist_tracks(&self, playlist_id: i64) -> fdo::Result<String> {
        let tracks = self
            .player
            .lock()
            .await
            .playlist_tracks(playlist_id)
            .map_err(map_bili_error)?;
        to_json(&tracks)
    }

    async fn add_to_playlist(&self, playlist_id: i64, track_json: &str) -> fdo::Result<bool> {
        let track: Track = from_json(track_json, "Track")?;
        self.player
            .lock()
            .await
            .add_to_playlist(playlist_id, &track)
            .map_err(map_bili_error)
    }

    async fn remove_from_playlist(
        &self,
        playlist_id: i64,
        bvid: &str,
        cid: &str,
    ) -> fdo::Result<bool> {
        self.player
            .lock()
            .await
            .remove_from_playlist(playlist_id, bvid, cid)
            .map_err(map_bili_error)
    }

    async fn toggle_like(&self, track_json: &str) -> fdo::Result<bool> {
        let track: Track = from_json(track_json, "Track")?;
        self.player
            .lock()
            .await
            .toggle_like(&track)
            .map_err(map_bili_error)
    }

    async fn get_history(&self, limit: u32) -> fdo::Result<String> {
        let tracks = self
            .player
            .lock()
            .await
            .get_history(limit as usize)
            .map_err(map_bili_error)?;
        to_json(&tracks)
    }

    async fn get_listening_stats(&self) -> fdo::Result<String> {
        let stats = self
            .player
            .lock()
            .await
            .get_listening_stats()
            .map_err(map_bili_error)?;
        to_json(&stats)
    }

    async fn get_lyrics(&self) -> fdo::Result<String> {
        let lyrics = self.player.lock().await.current_lyrics();
        to_json(&lyrics)
    }

    async fn set_lyric_offset(&self, offset_ms: i64) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .set_lyric_offset(offset_ms)
            .map_err(map_bili_error)
    }

    async fn start_sms_login(&self, country_cid: &str, phone: &str) -> fdo::Result<String> {
        self.sms_auth
            .send_sms_code(country_cid, phone)
            .await
            .map_err(map_bili_error)
    }

    async fn submit_sms_code(
        &self,
        country_cid: &str,
        phone: &str,
        code: &str,
        captcha_key: &str,
    ) -> fdo::Result<String> {
        let expected_epoch = self.player.lock().await.auth_epoch();
        let status = self
            .sms_auth
            .submit_sms(country_cid, phone, code, captcha_key)
            .await
            .map_err(map_bili_error)?;
        let mut player = self.player.lock().await;
        if player.auth_epoch() == expected_epoch {
            player.bump_auth_epoch();
            player.set_auth_status(status.clone());
        }
        to_json(&status)
    }

    async fn get_auth_status(&self) -> fdo::Result<String> {
        let status = self.player.lock().await.auth_status();
        to_json(&status)
    }

    async fn start_qr_login(&self) -> fdo::Result<String> {
        let info = self.auth.generate().await.map_err(map_bili_error)?;
        to_json(&info)
    }

    async fn poll_qr_login(&self, qrcode_key: &str) -> fdo::Result<String> {
        let poll_status = self
            .auth
            .poll(qrcode_key)
            .await
            .map_err(map_bili_error)?;
        if poll_status == QrPollStatus::Success {
            let new_epoch = self.player.lock().await.bump_auth_epoch();
            let auth_epoch = self.auth.auth_epoch();
            let refreshed = match self.auth.restore_session_for_epoch(auth_epoch).await {
                Ok(Some(status)) => status,
                Ok(None) => return to_json(&poll_status),
                Err(err) => AuthStatus {
                    logged_in: true,
                    degraded_reason: Some(err.to_string()),
                    ..AuthStatus::default()
                },
            };
            let _ = self
                .player
                .lock()
                .await
                .set_auth_status_if_epoch(new_epoch, refreshed);
        }
        to_json(&poll_status)
    }

    async fn logout(&self) -> fdo::Result<()> {
        self.auth.logout().await.map_err(map_bili_error)?;
        let mut player = self.player.lock().await;
        player.bump_auth_epoch();
        player.set_auth_status(AuthStatus::default());
        Ok(())
    }

    async fn quit(&self) -> fdo::Result<()> {
        let _ = self.shutdown_tx.send(true);
        Ok(())
    }

    #[zbus(signal)]
    pub async fn state_changed(emitter: &SignalEmitter<'_>, state_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn metadata_changed(
        emitter: &SignalEmitter<'_>,
        track_json: &str,
        cover_path: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn queue_changed(
        emitter: &SignalEmitter<'_>,
        items_json: &str,
        current_index: i64,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn playlist_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn lyrics_changed(
        emitter: &SignalEmitter<'_>,
        lyrics_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn visualizer_frame(
        emitter: &SignalEmitter<'_>,
        frame_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn login_state_changed(
        emitter: &SignalEmitter<'_>,
        status_json: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn session_replaced(
        emitter: &SignalEmitter<'_>,
        target_bus_name: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn error_occurred(
        emitter: &SignalEmitter<'_>,
        category: &str,
        message: &str,
    ) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use bilimusic_core::models::{Artist, TrackId};

    fn error_message(err: fdo::Error) -> String {
        err.to_string()
    }

    #[test]
    fn maps_bili_errors_to_uniform_dbus_categories() {
        assert!(error_message(map_bili_error(BiliError::InvalidArgument("x".into())))
            .contains("InvalidArgument:"));
        assert!(error_message(map_bili_error(BiliError::NotFound("x".into())))
            .contains("NotFound:"));
        assert!(error_message(map_bili_error(BiliError::NotAuthenticated("x".into())))
            .contains("NotAuthenticated:"));
        assert!(error_message(map_bili_error(BiliError::PermissionDenied("x".into())))
            .contains("PermissionDenied:"));
        assert!(error_message(map_bili_error(BiliError::RiskControl("x".into())))
            .contains("PermissionDenied:"));
        assert!(error_message(map_bili_error(BiliError::ChargeOnlyPreview("x".into())))
            .contains("PermissionDenied:"));
        assert!(error_message(map_bili_error(BiliError::Busy("x".into())))
            .contains("Busy:"));
        assert!(error_message(map_bili_error(BiliError::Network("x".into())))
            .contains("NetworkError:"));
        assert!(error_message(map_bili_error(BiliError::Upstream("x".into())))
            .contains("UpstreamError:"));
        assert!(error_message(map_bili_error(BiliError::Playback("x".into())))
            .contains("PlaybackError:"));
        assert!(error_message(map_bili_error(BiliError::Config("x".into())))
            .contains("InternalError:"));
        assert!(error_message(map_bili_error(BiliError::Keyring("x".into())))
            .contains("InternalError:"));
        assert!(error_message(map_bili_error(BiliError::Io(std::io::Error::other("x"))))
            .contains("InternalError:"));
        assert!(error_message(map_bili_error(BiliError::Internal("x".into())))
            .contains("InternalError:"));
    }

    #[test]
    fn parse_play_mode_accepts_snake_case_modes_only() {
        assert_eq!(parse_play_mode("sequential").unwrap(), PlayMode::Sequential);
        assert_eq!(parse_play_mode("loop_all").unwrap(), PlayMode::LoopAll);
        assert_eq!(parse_play_mode("loop_one").unwrap(), PlayMode::LoopOne);
        assert_eq!(parse_play_mode("shuffle").unwrap(), PlayMode::Shuffle);
        assert!(parse_play_mode("unknown").is_err());
    }

    #[test]
    fn video_details_roundtrips_json() {
        let details = VideoDetails {
            track: Track {
                id: TrackId::new("BV1xx", "123"),
                title: "Test".into(),
                artist: Artist {
                    id: Some("42".into()),
                    name: "Up".into(),
                },
                duration_secs: 90,
                cover_url: String::new(),
                page_count: 2,
                part_title: Some("P1".into()),
            },
            pages: vec![PageInfo {
                page: 1,
                cid: "123".into(),
                part: "P1".into(),
                duration_secs: 90,
            }],
        };
        let json = to_json(&details).unwrap();
        let parsed: VideoDetails = from_json(&json, "VideoDetails").unwrap();
        assert_eq!(parsed, details);
    }

    #[test]
    fn invalid_json_maps_to_invalid_argument_category() {
        let err = from_json::<AppConfig>("{not json", "AppConfig").unwrap_err();
        assert!(matches!(err, fdo::Error::InvalidArgs(_)));
        assert!(err.to_string().contains("InvalidArgument:"));
    }

    #[test]
    fn fav_items_page_and_optional_lyrics_serialize_cleanly() {
        use bilimusic_core::models::{LyricLine, LyricsDocument};

        let page = FavItemsPage {
            items: vec![Track {
                id: TrackId::new("BV1fav", "99"),
                title: "Fav".into(),
                artist: Artist {
                    id: Some("1".into()),
                    name: "Up".into(),
                },
                duration_secs: 120,
                cover_url: String::new(),
                page_count: 1,
                part_title: None,
            }],
            has_more: true,
        };
        let page_json = to_json(&page).unwrap();
        let parsed: FavItemsPage = from_json(&page_json, "FavItemsPage").unwrap();
        assert_eq!(parsed, page);

        let none_lyrics: Option<LyricsDocument> = None;
        assert_eq!(to_json(&none_lyrics).unwrap(), "null");

        let some_lyrics = Some(LyricsDocument {
            source: "netease".into(),
            lines: vec![LyricLine {
                time_ms: 500,
                text: "Hello".into(),
                translation: None,
                words: Vec::new(),
            }],
            offset_ms: -100,
        });
        let lyrics_json = to_json(&some_lyrics).unwrap();
        let decoded: Option<LyricsDocument> = from_json(&lyrics_json, "LyricsDocument").unwrap();
        assert_eq!(decoded, some_lyrics);
    }
}

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bilitune_core::auth::qr::QrAuthService;
use bilitune_core::auth::sms::{DEFAULT_GEETEST_TIMEOUT, SmsAuthService};
use bilitune_core::bili::api::{BiliApi, ResolvedStream};
use bilitune_core::bili::client::redact_sensitive;
use bilitune_core::cache::CoverCache;
use bilitune_core::config::{AppConfig, XdgPaths};
use bilitune_core::error::{BiliError, Result};
use bilitune_core::lyrics::LyricsService;
use bilitune_core::models::{
    AudioQuality, AuthStatus, BiliCollection, FavFolder, ListeningStats, LyricsDocument, PageInfo,
    PlayMode, PlaybackState, PlaybackStatus, Playlist, QrLoginInfo, QrPollStatus, QueueSnapshot,
    Track, VisualizerFrame,
};
use bilitune_core::storage::LibraryStore;
use tokio::sync::{Notify, broadcast, watch};

use crate::audio::gst_engine::clamp_volume;
use crate::audio::{AudioEngine, AudioEvent};

const EVENT_CHANNEL_CAPACITY: usize = 256;
const MAX_RECOVERY_ATTEMPTS: usize = 2;
const MAX_CONSECUTIVE_ERROR_SKIPS: usize = 5;
const DEFAULT_RETRY_BACKOFFS: [Duration; MAX_RECOVERY_ATTEMPTS] =
    [Duration::from_secs(1), Duration::from_secs(3)];
const HEALTHY_PLAYING_RESET_THRESHOLD: Duration = Duration::from_secs(5);
const DEFAULT_LOAD_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_BUFFERING_TIMEOUT: Duration = Duration::from_secs(15);
const RECOVERY_RESUME_MIN_POS_MS: u64 = 1500;
const MAX_HISTORY_LEN: usize = 200;
const MAX_ROAMING_SEEN: usize = 1000;
const LIBRARY_DB_FILENAME: &str = "bilitune.db";
pub const MIN_SEARCH_PAGE_SIZE: u32 = 1;
pub const MAX_SEARCH_PAGE_SIZE: u32 = 50;

static NEXT_CONFIG_TMP_ID: AtomicU64 = AtomicU64::new(0);

#[async_trait]
pub trait StreamResolver: Send + Sync {
    async fn resolve_audio_stream(
        &self,
        bvid: &str,
        cid: &str,
        preferred: AudioQuality,
    ) -> Result<ResolvedStream>;
    async fn search(&self, keyword: &str, page: u32) -> Result<Vec<Track>>;
    async fn search_collections(&self, _keyword: &str, _page: u32) -> Result<Vec<BiliCollection>> {
        Ok(Vec::new())
    }
    async fn video_details(&self, bvid: &str) -> Result<(Track, Vec<PageInfo>)>;
    async fn fetch_toplist(&self) -> Result<Vec<Track>>;
    async fn fetch_region_rcmd(&self, page: u32, count: u32) -> Result<Vec<Track>>;
    async fn fetch_related_tracks(&self, bvid: &str) -> Result<Vec<Track>>;
    async fn fetch_fav_folders(&self, uid: i64) -> Result<Vec<FavFolder>>;
    async fn fetch_fav_items(
        &self,
        folder: &FavFolder,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<Track>, bool)>;
}

#[async_trait]
impl StreamResolver for BiliApi {
    async fn resolve_audio_stream(
        &self,
        bvid: &str,
        cid: &str,
        preferred: AudioQuality,
    ) -> Result<ResolvedStream> {
        BiliApi::resolve_audio_stream(self, bvid, cid, preferred).await
    }

    async fn search(&self, keyword: &str, page: u32) -> Result<Vec<Track>> {
        BiliApi::search(self, keyword, page).await
    }

    async fn search_collections(&self, keyword: &str, page: u32) -> Result<Vec<BiliCollection>> {
        BiliApi::search_collections(self, keyword, page).await
    }

    async fn video_details(&self, bvid: &str) -> Result<(Track, Vec<PageInfo>)> {
        BiliApi::video_details(self, bvid).await
    }

    async fn fetch_toplist(&self) -> Result<Vec<Track>> {
        BiliApi::fetch_toplist(self).await
    }

    async fn fetch_region_rcmd(&self, page: u32, count: u32) -> Result<Vec<Track>> {
        BiliApi::fetch_region_rcmd(self, page, count).await
    }

    async fn fetch_related_tracks(&self, bvid: &str) -> Result<Vec<Track>> {
        BiliApi::fetch_related_tracks(self, bvid).await
    }

    async fn fetch_fav_folders(&self, uid: i64) -> Result<Vec<FavFolder>> {
        BiliApi::fetch_fav_folders(self, uid).await
    }

    async fn fetch_fav_items(
        &self,
        folder: &FavFolder,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<Track>, bool)> {
        BiliApi::fetch_fav_items(self, folder, page, page_size).await
    }
}

#[async_trait]
pub trait LyricsProvider: Send + Sync {
    async fn get_lyrics(&self, track: &Track, offset_ms: i64) -> Result<Option<LyricsDocument>>;
}

#[async_trait]
impl LyricsProvider for LyricsService {
    async fn get_lyrics(&self, track: &Track, offset_ms: i64) -> Result<Option<LyricsDocument>> {
        LyricsService::get_lyrics(self, track, offset_ms).await
    }
}

#[async_trait]
pub trait SmsAuthProvider: Send + Sync {
    async fn send_sms_code(&self, country_cid: &str, phone: &str) -> Result<String>;
    async fn submit_sms(
        &self,
        country_cid: &str,
        phone: &str,
        code: &str,
        captcha_key: &str,
    ) -> Result<AuthStatus>;
}

#[async_trait]
impl SmsAuthProvider for SmsAuthService {
    async fn send_sms_code(&self, country_cid: &str, phone: &str) -> Result<String> {
        if country_cid.trim().is_empty() {
            return Err(BiliError::InvalidArgument(
                "国家/地区代码不能为空".into(),
            ));
        }
        if phone.trim().is_empty() {
            return Err(BiliError::InvalidArgument("手机号不能为空".into()));
        }
        let challenge = self.start_captcha().await?;
        let result = self
            .run_browser_geetest(&challenge, DEFAULT_GEETEST_TIMEOUT)
            .await?;
        let sent = self
            .send_sms(country_cid, phone, &challenge, &result)
            .await?;
        Ok(sent.captcha_key)
    }

    async fn submit_sms(
        &self,
        country_cid: &str,
        phone: &str,
        code: &str,
        captcha_key: &str,
    ) -> Result<AuthStatus> {
        SmsAuthService::submit_sms(self, country_cid, phone, code, captcha_key).await
    }
}

#[async_trait]
pub trait CoverStore: Send + Sync {
    async fn ensure_cached(&self, url: &str) -> Result<PathBuf>;
}

#[async_trait]
impl CoverStore for CoverCache {
    async fn ensure_cached(&self, url: &str) -> Result<PathBuf> {
        CoverCache::ensure_cached(self, url).await
    }
}

#[async_trait]
pub trait AuthService: Send + Sync {
    async fn generate(&self) -> Result<QrLoginInfo>;
    async fn poll(&self, qrcode_key: &str) -> Result<QrPollStatus>;
    async fn restore_session(&self) -> Result<AuthStatus>;
    async fn restore_session_for_epoch(&self, expected_epoch: u64) -> Result<Option<AuthStatus>> {
        let _ = expected_epoch;
        self.restore_session().await.map(Some)
    }
    fn auth_epoch(&self) -> u64 {
        0
    }
    async fn logout(&self) -> Result<()>;
}

#[async_trait]
impl AuthService for QrAuthService {
    async fn generate(&self) -> Result<QrLoginInfo> {
        QrAuthService::generate(self).await
    }

    async fn poll(&self, qrcode_key: &str) -> Result<QrPollStatus> {
        QrAuthService::poll(self, qrcode_key).await
    }

    async fn restore_session(&self) -> Result<AuthStatus> {
        QrAuthService::restore_session(self).await
    }

    async fn restore_session_for_epoch(&self, expected_epoch: u64) -> Result<Option<AuthStatus>> {
        QrAuthService::restore_session_for_epoch(self, expected_epoch).await
    }

    fn auth_epoch(&self) -> u64 {
        QrAuthService::auth_epoch(self)
    }

    async fn logout(&self) -> Result<()> {
        QrAuthService::logout(self).await
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DaemonEvent {
    StateChanged(PlaybackState),
    MetadataChanged {
        track: Option<Track>,
        cover_path: Option<PathBuf>,
    },
    QueueChanged {
        items: Vec<Track>,
        current_index: Option<usize>,
    },
    PlaylistChanged,
    LyricsChanged(Option<LyricsDocument>),
    LoginStateChanged(AuthStatus),
    SessionReplaced {
        target_bus_name: String,
    },
    ErrorOccurred {
        category: String,
        message: String,
    },
}

#[derive(Clone, Copy, Debug)]
struct ClientSession {
    visualizer_active: bool,
}

#[derive(Debug, Default)]
pub struct ClientRegistry {
    active_single: Option<String>,
    clients: HashMap<String, ClientSession>,
}

impl ClientRegistry {
    pub fn register(&mut self, bus_name: &str, multi: bool) -> Option<String> {
        let mut evicted = None;
        if !multi {
            if let Some(prev) = self.active_single.take() {
                if prev != bus_name {
                    self.clients.remove(&prev);
                    evicted = Some(prev);
                }
            }
            self.active_single = Some(bus_name.to_string());
        } else if self.active_single.as_deref() == Some(bus_name) {
            self.active_single = None;
        }

        self.clients
            .entry(bus_name.to_string())
            .or_insert(ClientSession {
                visualizer_active: false,
            });
        evicted
    }

    pub fn unregister(&mut self, bus_name: &str) -> bool {
        let had_subscribers = self.has_visualizer_subscribers();
        self.clients.remove(bus_name);
        if self.active_single.as_deref() == Some(bus_name) {
            self.active_single = None;
        }
        had_subscribers && !self.has_visualizer_subscribers()
    }

    pub fn set_visualizer(&mut self, bus_name: &str, active: bool) -> Option<bool> {
        let before = self.has_visualizer_subscribers();
        let entry = self.clients.get_mut(bus_name)?;
        entry.visualizer_active = active;
        let after = self.has_visualizer_subscribers();
        (before != after).then_some(after)
    }

    pub fn has_visualizer_subscribers(&self) -> bool {
        self.clients.values().any(|s| s.visualizer_active)
    }
}

struct SharedState {
    queue: Vec<Track>,
    playback: PlaybackState,
    desired_playing: bool,
    loaded_generation: Option<u64>,
    recovery_attempts: usize,
    recovery_in_flight: bool,
    consecutive_error_skips: usize,
    current_cover: Option<(u64, PathBuf)>,
    current_lyrics: Option<LyricsDocument>,
    roaming_active: bool,
    roaming_in_flight: bool,
    roaming_seen: HashSet<String>,
    roaming_seen_order: VecDeque<String>,
    playing_since: Option<Instant>,
    listen_track: Option<Track>,
    listen_accum_ms: u64,
    listen_segment_start: Option<Instant>,
    preferred_quality: AudioQuality,
    pending_resume_position_ms: Option<(u64, u64)>,
    buffering_seq: u64,
}

const MIN_EFFECTIVE_LISTEN_MS: u64 = 30_000;

impl SharedState {
    fn start_listening_segment(&mut self) {
        if self.listen_track.is_none() {
            self.listen_track = self.playback.current_track.clone();
        }
        if self.listen_segment_start.is_none() && self.listen_track.is_some() {
            self.listen_segment_start = Some(Instant::now());
        }
    }

    fn pause_listening_segment(&mut self) {
        if let Some(t0) = self.listen_segment_start.take() {
            self.listen_accum_ms = self
                .listen_accum_ms
                .saturating_add(t0.elapsed().as_millis() as u64);
        }
    }

    fn live_listening_ms(&self) -> u64 {
        let extra = self
            .listen_segment_start
            .map(|t0| t0.elapsed().as_millis() as u64)
            .unwrap_or(0);
        self.listen_accum_ms.saturating_add(extra)
    }

    fn take_qualified_listening_session(&mut self, completed_eos: bool) -> Option<(Track, u64)> {
        self.pause_listening_segment();
        let track = self.listen_track.take()?;
        let listened_ms = std::mem::take(&mut self.listen_accum_ms);
        let short_track_ok = track.duration_secs > 0
            && track.duration_secs < 60
            && listened_ms >= track.duration_secs.saturating_mul(500);
        let qualified = listened_ms >= MIN_EFFECTIVE_LISTEN_MS
            || (completed_eos && listened_ms >= 5_000)
            || short_track_ok;
        qualified.then_some((track, listened_ms))
    }
}

fn commit_listening_session_nonfatal(
    store: &Arc<Mutex<LibraryStore>>,
    session: Option<(Track, u64)>,
) {
    let Some((track, listened_ms)) = session else {
        return;
    };
    if let Err(err) = lock_unpoisoned(store).record_play_event_now(&track, listened_ms) {
        tracing::warn!(
            error = %err,
            bvid = %track.id.bvid,
            listened_ms,
            "failed to record play_event"
        );
    }
}

#[derive(Clone)]
struct TaskContext {
    resolver: Arc<dyn StreamResolver>,
    covers: Arc<dyn CoverStore>,
    lyrics: Arc<dyn LyricsProvider>,
    store: Arc<Mutex<LibraryStore>>,
    engine: Arc<dyn AudioEngine>,
    engine_op_lock: Arc<Mutex<()>>,
    play_generation: Arc<AtomicU64>,
    shared: Arc<Mutex<SharedState>>,
    cancel_notify: Arc<Notify>,
    event_tx: broadcast::Sender<DaemonEvent>,
    retry_backoffs: [Duration; MAX_RECOVERY_ATTEMPTS],
    load_timeout: Duration,
    buffering_timeout: Duration,
}

impl TaskContext {
    fn is_current(&self, generation: u64) -> bool {
        self.play_generation.load(Ordering::Acquire) == generation
    }

    fn emit(&self, event: DaemonEvent) {
        let _ = self.event_tx.send(event);
    }

    fn transition_to_error(
        &self,
        generation: u64,
        category: &str,
        message: String,
    ) {
        let skip_plan = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            let mut st = lock_unpoisoned(&self.shared);
            if !self.is_current(generation) {
                return;
            }
            let len = st.queue.len();
            let max_skips = MAX_CONSECUTIVE_ERROR_SKIPS.min(len.saturating_sub(1));
            let next_idx = if st.desired_playing
                && category != "risk_control"
                && len > 1
                && st.consecutive_error_skips < max_skips
            {
                st.playback.current_index.and_then(|cur| {
                    if cur >= len {
                        return None;
                    }
                    match st.playback.play_mode {
                        PlayMode::Sequential => (cur + 1 < len).then_some(cur + 1),
                        PlayMode::LoopAll | PlayMode::LoopOne => Some((cur + 1) % len),
                        PlayMode::Shuffle => Some(pick_shuffle_index(len, Some(cur))),
                    }
                })
            } else {
                None
            };

            if let Some(next_idx) = next_idx {
                let next_track = st.queue[next_idx].clone();
                let next_gen = bump_generation(&self.play_generation, &self.cancel_notify);
                st.consecutive_error_skips += 1;
                st.desired_playing = true;
                st.loaded_generation = None;
                st.recovery_attempts = 0;
                st.recovery_in_flight = false;
                st.roaming_in_flight = false;
                st.current_cover = None;
                st.current_lyrics = None;
                st.playing_since = None;
                st.pending_resume_position_ms = None;
                st.buffering_seq = st.buffering_seq.wrapping_add(1);
                record_roaming_seen(&mut st, &next_track.id.bvid);
                st.playback.status = PlaybackStatus::Loading;
                st.playback.current_index = Some(next_idx);
                st.playback.current_track = Some(next_track.clone());
                st.playback.position_ms = 0;
                st.playback.duration_ms = next_track.duration_secs.saturating_mul(1000);
                st.playback.error_message = None;
                let _ = self.engine.stop();
                Some((next_gen, next_track, st.playback.clone()))
            } else {
                st.desired_playing = false;
                st.loaded_generation = None;
                st.recovery_in_flight = false;
                st.playing_since = None;
                st.pending_resume_position_ms = None;
                st.buffering_seq = st.buffering_seq.wrapping_add(1);
                st.playback.status = PlaybackStatus::Error;
                st.playback.error_message = Some(message.clone());
                None
            }
        };

        if let Some((next_gen, next_track, next_snapshot)) = skip_plan {
            self.emit(DaemonEvent::ErrorOccurred {
                category: category.to_string(),
                message: format!("{message}，已自动跳过至下一首"),
            });
            start_playback_tasks(self.clone(), next_gen, next_track, next_snapshot);
        } else {
            let snapshot = lock_unpoisoned(&self.shared).playback.clone();
            self.emit(DaemonEvent::StateChanged(snapshot));
            self.emit(DaemonEvent::ErrorOccurred {
                category: category.to_string(),
                message,
            });
        }
    }
}

pub struct PlayerService {
    resolver: Arc<dyn StreamResolver>,
    covers: Arc<dyn CoverStore>,
    auth: Arc<dyn AuthService>,
    sms_auth: Arc<dyn SmsAuthProvider>,
    lyrics: Arc<dyn LyricsProvider>,
    store: Arc<Mutex<LibraryStore>>,
    engine: Arc<dyn AudioEngine>,
    engine_op_lock: Arc<Mutex<()>>,
    paths: XdgPaths,
    config: AppConfig,
    history: Vec<usize>,
    clients: ClientRegistry,
    auth_status: AuthStatus,
    auth_epoch: u64,
    restore_abort: Option<tokio::task::AbortHandle>,
    play_generation: Arc<AtomicU64>,
    shared: Arc<Mutex<SharedState>>,
    cancel_notify: Arc<Notify>,
    event_tx: broadcast::Sender<DaemonEvent>,
    retry_backoffs: [Duration; MAX_RECOVERY_ATTEMPTS],
    load_timeout: Duration,
    buffering_timeout: Duration,
}

impl PlayerService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        api: Arc<BiliApi>,
        covers: Arc<CoverCache>,
        auth: Arc<QrAuthService>,
        sms_auth: Arc<SmsAuthService>,
        lyrics: Arc<LyricsService>,
        engine: Arc<dyn AudioEngine>,
        paths: XdgPaths,
        config: AppConfig,
    ) -> Result<Self> {
        let db_path = paths.data_dir.join(LIBRARY_DB_FILENAME);
        let store = Arc::new(Mutex::new(LibraryStore::open(&db_path)?));
        Ok(Self::new_with_providers(
            api, covers, auth, sms_auth, lyrics, store, engine, paths, config,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_providers(
        resolver: Arc<dyn StreamResolver>,
        covers: Arc<dyn CoverStore>,
        auth: Arc<dyn AuthService>,
        sms_auth: Arc<dyn SmsAuthProvider>,
        lyrics: Arc<dyn LyricsProvider>,
        store: Arc<Mutex<LibraryStore>>,
        engine: Arc<dyn AudioEngine>,
        paths: XdgPaths,
        config: AppConfig,
    ) -> Self {
        let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let mut playback = PlaybackState {
            play_mode: config.default_play_mode,
            ..PlaybackState::default()
        };
        let mut queue = Vec::new();
        match lock_unpoisoned(&store).load_queue_snapshot() {
            Ok(Some(snapshot)) => {
                playback.play_mode = snapshot.play_mode;
                queue = snapshot.items;
                let valid_idx = snapshot.current_index.filter(|&i| i < queue.len());
                playback.current_index = valid_idx;
                if let Some(idx) = valid_idx {
                    let track = queue[idx].clone();
                    let duration_ms = track.duration_secs.saturating_mul(1000);
                    playback.duration_ms = duration_ms;
                    playback.position_ms = if duration_ms > 0 {
                        snapshot.position_ms.min(duration_ms)
                    } else {
                        snapshot.position_ms
                    };
                    playback.current_track = Some(track);
                }
                playback.status = PlaybackStatus::Idle;
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(error = %err, "failed to load persisted queue snapshot on startup");
            }
        }
        let preferred_quality = config.preferred_quality;
        Self {
            resolver,
            covers,
            auth,
            sms_auth,
            lyrics,
            store,
            engine,
            engine_op_lock: Arc::new(Mutex::new(())),
            paths,
            config,
            history: Vec::new(),
            clients: ClientRegistry::default(),
            auth_status: AuthStatus::default(),
            auth_epoch: 0,
            restore_abort: None,
            play_generation: Arc::new(AtomicU64::new(0)),
            shared: Arc::new(Mutex::new(SharedState {
                queue,
                playback,
                desired_playing: false,
                loaded_generation: None,
                recovery_attempts: 0,
                recovery_in_flight: false,
                consecutive_error_skips: 0,
                current_cover: None,
                current_lyrics: None,
                roaming_active: false,
                roaming_in_flight: false,
                roaming_seen: HashSet::new(),
                roaming_seen_order: VecDeque::new(),
                playing_since: None,
                listen_track: None,
                listen_accum_ms: 0,
                listen_segment_start: None,
                preferred_quality,
                pending_resume_position_ms: None,
                buffering_seq: 0,
            })),
            cancel_notify: Arc::new(Notify::new()),
            event_tx,
            retry_backoffs: DEFAULT_RETRY_BACKOFFS,
            load_timeout: DEFAULT_LOAD_TIMEOUT,
            buffering_timeout: DEFAULT_BUFFERING_TIMEOUT,
        }
    }

    #[cfg(test)]
    pub fn new_with_mock_engine() -> Self {
        let paths = XdgPaths {
            config_dir: std::env::temp_dir().join("bilitune-mock-config"),
            data_dir: std::env::temp_dir().join("bilitune-mock-data"),
            cache_dir: std::env::temp_dir().join("bilitune-mock-cache"),
        };
        let store = Arc::new(Mutex::new(
            LibraryStore::open_in_memory().expect("in-memory LibraryStore"),
        ));
        Self::new_with_providers(
            Arc::new(tests::MockResolver::new()),
            Arc::new(tests::MockCovers::new()),
            Arc::new(tests::MockAuth::new()),
            Arc::new(tests::MockSmsAuth::new()),
            Arc::new(tests::MockLyrics::new()),
            store,
            Arc::new(tests::MockEngine::new()),
            paths,
            AppConfig::default(),
        )
    }

    #[cfg(test)]
    fn set_retry_backoffs(&mut self, backoffs: [Duration; MAX_RECOVERY_ATTEMPTS]) {
        self.retry_backoffs = backoffs;
    }

    #[cfg(test)]
    fn set_load_timeout(&mut self, timeout: Duration) {
        self.load_timeout = timeout;
    }

    #[cfg(test)]
    fn set_buffering_timeout(&mut self, timeout: Duration) {
        self.buffering_timeout = timeout;
    }

    fn task_context(&self) -> TaskContext {
        TaskContext {
            resolver: Arc::clone(&self.resolver),
            covers: Arc::clone(&self.covers),
            lyrics: Arc::clone(&self.lyrics),
            store: Arc::clone(&self.store),
            engine: Arc::clone(&self.engine),
            engine_op_lock: Arc::clone(&self.engine_op_lock),
            play_generation: Arc::clone(&self.play_generation),
            shared: Arc::clone(&self.shared),
            cancel_notify: Arc::clone(&self.cancel_notify),
            event_tx: self.event_tx.clone(),
            retry_backoffs: self.retry_backoffs,
            load_timeout: self.load_timeout,
            buffering_timeout: self.buffering_timeout,
        }
    }

    fn emit(&self, event: DaemonEvent) {
        let _ = self.event_tx.send(event);
    }

    fn persist_queue_snapshot(&self) {
        save_queue_snapshot_from_shared(&self.shared, &self.store, &self.engine);
    }

    fn emit_queue_changed(&self) {
        let (items, current_index) = {
            let st = lock_unpoisoned(&self.shared);
            (st.queue.clone(), st.playback.current_index)
        };
        self.emit(DaemonEvent::QueueChanged {
            items,
            current_index,
        });
    }

    fn current_generation(&self) -> u64 {
        self.play_generation.load(Ordering::Acquire)
    }

    pub fn next_generation(&mut self) -> u64 {
        bump_generation(&self.play_generation, &self.cancel_notify)
    }

    pub fn is_current_generation(&self, generation: u64) -> bool {
        self.current_generation() == generation
    }

    pub fn state(&self) -> PlaybackState {
        let mut st = lock_unpoisoned(&self.shared).playback.clone();
        if matches!(
            st.status,
            PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Buffering
        ) {
            st.position_ms = self.engine.position_ms();
        }
        st
    }

    pub fn queue(&self) -> Vec<Track> {
        lock_unpoisoned(&self.shared).queue.clone()
    }

    pub fn queue_len(&self) -> usize {
        lock_unpoisoned(&self.shared).queue.len()
    }

    pub fn current_index(&self) -> Option<usize> {
        lock_unpoisoned(&self.shared).playback.current_index
    }

    pub fn current_lyrics(&self) -> Option<LyricsDocument> {
        lock_unpoisoned(&self.shared).current_lyrics.clone()
    }

    pub fn current_cover_path(&self) -> Option<PathBuf> {
        let current_gen = self.current_generation();
        let st = lock_unpoisoned(&self.shared);
        st.current_cover
            .as_ref()
            .filter(|(gen, _)| *gen == current_gen)
            .map(|(_, path)| path.clone())
    }

    pub fn set_queue(&mut self, items: Vec<Track>) {
        self.history.clear();
        {
            let mut st = lock_unpoisoned(&self.shared);
            st.queue = items;
            st.current_cover = None;
            st.current_lyrics = None;
            if st.queue.is_empty() {
                st.playback.current_index = None;
                st.playback.current_track = None;
            } else {
                let first = st.queue[0].clone();
                st.playback.current_index = Some(0);
                st.playback.current_track = Some(first);
            }
        }
        self.persist_queue_snapshot();
        self.emit_queue_changed();
    }

    pub fn set_current_index(&mut self, index: usize) {
        let updated = {
            let mut st = lock_unpoisoned(&self.shared);
            let Some(track) = st.queue.get(index).cloned() else {
                return;
            };
            st.playback.current_index = Some(index);
            st.playback.current_track = Some(track);
            true
        };
        if updated {
            self.persist_queue_snapshot();
        }
    }

    pub fn set_play_mode(&mut self, mode: PlayMode) {
        let live_pos = self.engine.position_ms();
        let snapshot = {
            let mut st = lock_unpoisoned(&self.shared);
            st.playback.play_mode = mode;
            if matches!(
                st.playback.status,
                PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Buffering
            ) {
                st.playback.position_ms = live_pos;
            }
            st.playback.clone()
        };
        self.persist_queue_snapshot();
        self.emit(DaemonEvent::StateChanged(snapshot));
    }

    pub fn next_index_on_eos(&self) -> Option<usize> {
        let st = lock_unpoisoned(&self.shared);
        let len = st.queue.len();
        if len == 0 {
            return None;
        }
        let cur = st.playback.current_index?;
        if cur >= len {
            return None;
        }
        let mode = st.playback.play_mode;
        match mode {
            PlayMode::Sequential => (cur + 1 < len).then_some(cur + 1),
            PlayMode::LoopAll => (len > 1).then_some((cur + 1) % len),
            PlayMode::LoopOne => Some(cur),
            PlayMode::Shuffle => (len > 1).then(|| pick_shuffle_index(len, Some(cur))),
        }
    }

    fn next_index_manual(&self) -> Option<usize> {
        let st = lock_unpoisoned(&self.shared);
        let len = st.queue.len();
        if len == 0 {
            return None;
        }
        let Some(cur) = st.playback.current_index.filter(|&i| i < len) else {
            return Some(0);
        };
        let mode = st.playback.play_mode;
        match mode {
            PlayMode::Sequential => (cur + 1 < len).then_some(cur + 1),
            PlayMode::LoopAll | PlayMode::LoopOne => Some((cur + 1) % len),
            PlayMode::Shuffle => Some(pick_shuffle_index(len, Some(cur))),
        }
    }

    fn previous_index_manual(&mut self) -> Option<usize> {
        let (len, cur_opt, mode) = {
            let st = lock_unpoisoned(&self.shared);
            (
                st.queue.len(),
                st.playback.current_index,
                st.playback.play_mode,
            )
        };
        if len == 0 {
            return None;
        }
        let Some(cur) = cur_opt.filter(|&i| i < len) else {
            return Some(0);
        };
        match mode {
            PlayMode::Sequential => Some(cur.saturating_sub(1)),
            PlayMode::LoopAll | PlayMode::LoopOne => Some((cur + len - 1) % len),
            PlayMode::Shuffle => {
                while let Some(prev) = self.history.pop() {
                    if prev < len && prev != cur {
                        return Some(prev);
                    }
                }
                Some((cur + len - 1) % len)
            }
        }
    }

    fn push_history(&mut self, index: usize) {
        if self.history.last() == Some(&index) {
            return;
        }
        self.history.push(index);
        if self.history.len() > MAX_HISTORY_LEN {
            let overflow = self.history.len() - MAX_HISTORY_LEN;
            self.history.drain(..overflow);
        }
    }

    pub fn enqueue(&mut self, track: Track) -> usize {
        let idx = {
            let mut st = lock_unpoisoned(&self.shared);
            let idx = st.queue.len();
            st.queue.push(track);
            idx
        };
        self.persist_queue_snapshot();
        self.emit_queue_changed();
        idx
    }

    pub async fn play_track(&mut self, track: Track) -> Result<()> {
        let existing = lock_unpoisoned(&self.shared)
            .queue
            .iter()
            .position(|t| t.id == track.id);
        let index = if let Some(pos) = existing {
            pos
        } else {
            self.enqueue(track)
        };
        self.play_at(index).await
    }

    pub async fn play_at(&mut self, index: usize) -> Result<()> {
        let (track, queue_len) = {
            let st = lock_unpoisoned(&self.shared);
            (st.queue.get(index).cloned(), st.queue.len())
        };
        let Some(track) = track else {
            return Err(BiliError::InvalidArgument(format!(
                "queue index {index} out of bounds (len={queue_len})"
            )));
        };

        let (generation, snapshot) = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            let generation = bump_generation(&self.play_generation, &self.cancel_notify);

            let (snapshot, finished_session) = {
                let mut st = lock_unpoisoned(&self.shared);
                let finished_session = st.take_qualified_listening_session(false);
                st.desired_playing = true;
                st.loaded_generation = None;
                st.recovery_attempts = 0;
                st.recovery_in_flight = false;
                st.consecutive_error_skips = 0;
                st.roaming_in_flight = false;
                st.current_cover = None;
                st.current_lyrics = None;
                st.playing_since = None;
                st.pending_resume_position_ms = None;
                st.buffering_seq = st.buffering_seq.wrapping_add(1);
                record_roaming_seen(&mut st, &track.id.bvid);
                st.playback.status = PlaybackStatus::Loading;
                st.playback.current_index = Some(index);
                st.playback.current_track = Some(track.clone());
                st.playback.position_ms = 0;
                st.playback.duration_ms = track.duration_secs.saturating_mul(1000);
                st.playback.error_message = None;
                (st.playback.clone(), finished_session)
            };
            commit_listening_session_nonfatal(&self.store, finished_session);

            let _ = self.engine.stop();
            (generation, snapshot)
        };

        let ctx = self.task_context();
        start_playback_tasks(ctx, generation, track, snapshot);
        Ok(())
    }

    pub async fn next(&mut self) -> Result<()> {
        let Some(next_idx) = self.next_index_manual() else {
            if self.queue_len() > 0 {
                self.enter_ended_state();
            }
            return Ok(());
        };
        if let Some(cur) = self.current_index() {
            self.push_history(cur);
        }
        self.play_at(next_idx).await
    }

    pub async fn previous(&mut self) -> Result<()> {
        let Some(prev_idx) = self.previous_index_manual() else {
            return Ok(());
        };
        self.play_at(prev_idx).await
    }

    pub fn remove_from_queue(&mut self, index: usize) -> Result<Track> {
        let (removed, remaining_len, next_track_for_active) = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            let mut st = lock_unpoisoned(&self.shared);
            if index >= st.queue.len() {
                return Err(BiliError::InvalidArgument(format!(
                    "queue index {index} out of bounds (len={})",
                    st.queue.len()
                )));
            }
            let removed = st.queue.remove(index);
            let len = st.queue.len();
            let next_track = if len > 0 && st.playback.current_index == Some(index) {
                let next_idx = index.min(len - 1);
                Some((next_idx, st.queue[next_idx].clone()))
            } else {
                None
            };
            (removed, len, next_track)
        };
        self.history.retain_mut(|i| {
            if *i == index {
                false
            } else {
                if *i > index {
                    *i -= 1;
                }
                true
            }
        });

        if remaining_len == 0 {
            let snapshot = {
                let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
                bump_generation(&self.play_generation, &self.cancel_notify);
                let _ = self.engine.stop();
                let mut st = lock_unpoisoned(&self.shared);
                st.desired_playing = false;
                st.loaded_generation = None;
                st.recovery_attempts = 0;
                st.recovery_in_flight = false;
                st.consecutive_error_skips = 0;
                st.roaming_in_flight = false;
                st.current_cover = None;
                st.current_lyrics = None;
                st.playing_since = None;
                st.pending_resume_position_ms = None;
                st.buffering_seq = st.buffering_seq.wrapping_add(1);
                st.playback.status = PlaybackStatus::Idle;
                st.playback.current_index = None;
                st.playback.current_track = None;
                st.playback.position_ms = 0;
                st.playback.duration_ms = 0;
                st.playback.error_message = None;
                st.playback.clone()
            };
            self.persist_queue_snapshot();
            self.emit_queue_changed();
            self.emit(DaemonEvent::MetadataChanged {
                track: None,
                cover_path: None,
            });
            self.emit(DaemonEvent::LyricsChanged(None));
            self.emit(DaemonEvent::StateChanged(snapshot));
            return Ok(removed);
        }

        if let Some((next_idx, next_track)) = next_track_for_active {
            let snapshot = {
                let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
                bump_generation(&self.play_generation, &self.cancel_notify);
                let _ = self.engine.stop();
                let mut st = lock_unpoisoned(&self.shared);
                st.desired_playing = false;
                st.loaded_generation = None;
                st.recovery_attempts = 0;
                st.recovery_in_flight = false;
                st.consecutive_error_skips = 0;
                st.roaming_in_flight = false;
                st.current_cover = None;
                st.current_lyrics = None;
                st.playing_since = None;
                st.pending_resume_position_ms = None;
                st.buffering_seq = st.buffering_seq.wrapping_add(1);
                st.playback.status = PlaybackStatus::Idle;
                st.playback.current_index = Some(next_idx);
                st.playback.current_track = Some(next_track.clone());
                st.playback.position_ms = 0;
                st.playback.duration_ms = next_track.duration_secs.saturating_mul(1000);
                st.playback.error_message = None;
                st.playback.clone()
            };
            self.persist_queue_snapshot();
            self.emit_queue_changed();
            self.emit(DaemonEvent::MetadataChanged {
                track: Some(next_track),
                cover_path: None,
            });
            self.emit(DaemonEvent::LyricsChanged(None));
            self.emit(DaemonEvent::StateChanged(snapshot));
        } else {
            {
                let mut st = lock_unpoisoned(&self.shared);
                if let Some(cur) = st.playback.current_index.as_mut() {
                    if *cur > index {
                        *cur -= 1;
                    }
                }
            }
            self.persist_queue_snapshot();
            self.emit_queue_changed();
        }

        Ok(removed)
    }

    pub fn move_queue_item(&mut self, from: usize, to: usize) -> Result<()> {
        let state_snapshot = {
            let mut st = lock_unpoisoned(&self.shared);
            let len = st.queue.len();
            if from >= len || to >= len {
                return Err(BiliError::InvalidArgument(format!(
                    "move indices ({from} -> {to}) out of bounds (len={len})"
                )));
            }
            if from == to {
                return Ok(());
            }

            let item = st.queue.remove(from);
            st.queue.insert(to, item);

            for idx in &mut self.history {
                *idx = remap_moved_index(*idx, from, to);
            }

            if let Some(cur) = st.playback.current_index {
                let next_cur = remap_moved_index(cur, from, to);
                if next_cur != cur {
                    st.playback.current_index = Some(next_cur);
                    Some(st.playback.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        self.persist_queue_snapshot();
        self.emit_queue_changed();
        if let Some(snapshot) = state_snapshot {
            self.emit(DaemonEvent::StateChanged(snapshot));
        }
        Ok(())
    }

    pub fn clear_queue(&mut self) {
        self.history.clear();
        let snapshot = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            bump_generation(&self.play_generation, &self.cancel_notify);
            let _ = self.engine.stop();
            let mut st = lock_unpoisoned(&self.shared);
            let finished = st.take_qualified_listening_session(false);
            st.queue.clear();
            st.desired_playing = false;
            st.loaded_generation = None;
            st.recovery_attempts = 0;
            st.recovery_in_flight = false;
            st.roaming_active = false;
            st.roaming_in_flight = false;
            st.roaming_seen.clear();
            st.roaming_seen_order.clear();
            st.current_cover = None;
            st.current_lyrics = None;
            st.playing_since = None;
            st.pending_resume_position_ms = None;
            st.buffering_seq = st.buffering_seq.wrapping_add(1);
            st.playback.status = PlaybackStatus::Idle;
            st.playback.current_index = None;
            st.playback.current_track = None;
            st.playback.position_ms = 0;
            st.playback.duration_ms = 0;
            st.playback.error_message = None;
            let snap = st.playback.clone();
            drop(st);
            commit_listening_session_nonfatal(&self.store, finished);
            snap
        };
        self.persist_queue_snapshot();
        self.emit_queue_changed();
        self.emit(DaemonEvent::MetadataChanged {
            track: None,
            cover_path: None,
        });
        self.emit(DaemonEvent::LyricsChanged(None));
        self.emit(DaemonEvent::StateChanged(snapshot));
    }

    /// Replace the playback queue with `tracks` and immediately start playing at `start_index`.
    pub async fn play_tracks(&mut self, tracks: Vec<Track>, start_index: usize) -> Result<()> {
        if tracks.is_empty() {
            return Err(BiliError::InvalidArgument(
                "tracks must not be empty".into(),
            ));
        }
        let target = start_index.min(tracks.len() - 1);
        {
            let mut st = lock_unpoisoned(&self.shared);
            st.roaming_active = false;
            st.roaming_in_flight = false;
        }
        self.set_queue(tracks);
        self.play_at(target).await
    }

    pub async fn play_pause(&mut self) -> Result<()> {
        let status = lock_unpoisoned(&self.shared).playback.status;
        if matches!(
            status,
            PlaybackStatus::Playing
                | PlaybackStatus::Buffering
                | PlaybackStatus::Loading
                | PlaybackStatus::Recovering
        ) {
            self.pause()
        } else {
            self.play().await
        }
    }

    pub async fn play(&mut self) -> Result<()> {
        let len = self.queue_len();
        if len == 0 {
            return Ok(());
        }
        let idx = self.current_index().unwrap_or(0).min(len - 1);
        let resumed = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            let can_resume = {
                let st = lock_unpoisoned(&self.shared);
                st.loaded_generation == Some(self.current_generation())
                    && st.playback.status == PlaybackStatus::Paused
            };
            if can_resume {
                self.engine.play()?;
                let live_pos = self.engine.position_ms();
                let mut st = lock_unpoisoned(&self.shared);
                st.desired_playing = true;
                st.playing_since = Some(Instant::now());
                st.start_listening_segment();
                st.playback.status = PlaybackStatus::Playing;
                st.playback.position_ms = live_pos;
                st.playback.error_message = None;
                Some(st.playback.clone())
            } else {
                None
            }
        };
        if let Some(snapshot) = resumed {
            self.emit(DaemonEvent::StateChanged(snapshot));
            Ok(())
        } else {
            self.play_at(idx).await
        }
    }

    pub fn pause(&mut self) -> Result<()> {
        let snapshot = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            let status = lock_unpoisoned(&self.shared).playback.status;
            match status {
                PlaybackStatus::Loading | PlaybackStatus::Recovering => {
                    bump_generation(&self.play_generation, &self.cancel_notify);
                    let _ = self.engine.pause();
                    let pos = self.engine.position_ms();
                    let mut st = lock_unpoisoned(&self.shared);
                    st.desired_playing = false;
                    st.loaded_generation = None;
                    st.recovery_in_flight = false;
                    st.roaming_in_flight = false;
                    st.playing_since = None;
                    st.pending_resume_position_ms = None;
                    st.buffering_seq = st.buffering_seq.wrapping_add(1);
                    st.playback.status = PlaybackStatus::Paused;
                    st.playback.position_ms = pos;
                    Some(st.playback.clone())
                }
                PlaybackStatus::Playing | PlaybackStatus::Buffering => {
                    self.engine.pause()?;
                    let pos = self.engine.position_ms();
                    let mut st = lock_unpoisoned(&self.shared);
                    st.desired_playing = false;
                    st.playing_since = None;
                    st.pause_listening_segment();
                    st.buffering_seq = st.buffering_seq.wrapping_add(1);
                    st.playback.status = PlaybackStatus::Paused;
                    st.playback.position_ms = pos;
                    Some(st.playback.clone())
                }
                _ => {
                    lock_unpoisoned(&self.shared).desired_playing = false;
                    None
                }
            }
        };
        if let Some(snapshot) = snapshot {
            self.persist_queue_snapshot();
            self.emit(DaemonEvent::StateChanged(snapshot));
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        let (stop_res, snapshot) = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            bump_generation(&self.play_generation, &self.cancel_notify);
            let stop_res = self.engine.stop();
            let (snapshot, finished) = {
                let mut st = lock_unpoisoned(&self.shared);
                let finished = st.take_qualified_listening_session(false);
                st.desired_playing = false;
                st.loaded_generation = None;
                st.recovery_attempts = 0;
                st.recovery_in_flight = false;
                st.consecutive_error_skips = 0;
                st.roaming_in_flight = false;
                st.playing_since = None;
                st.pending_resume_position_ms = None;
                st.buffering_seq = st.buffering_seq.wrapping_add(1);
                st.playback.status = PlaybackStatus::Idle;
                st.playback.position_ms = 0;
                st.playback.error_message = None;
                (st.playback.clone(), finished)
            };
            commit_listening_session_nonfatal(&self.store, finished);
            (stop_res, snapshot)
        };
        self.persist_queue_snapshot();
        self.emit(DaemonEvent::StateChanged(snapshot));
        stop_res
    }

    pub fn shutdown(&mut self) -> Result<()> {
        let (stop_res, snapshot) = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            bump_generation(&self.play_generation, &self.cancel_notify);
            // Persist current snapshot (including live engine position_ms while active)
            // before stopping the engine and resetting playback state.
            self.persist_queue_snapshot();
            let stop_res = self.engine.stop();
            let (snapshot, finished) = {
                let mut st = lock_unpoisoned(&self.shared);
                let finished = st.take_qualified_listening_session(false);
                st.desired_playing = false;
                st.loaded_generation = None;
                st.recovery_attempts = 0;
                st.recovery_in_flight = false;
                st.consecutive_error_skips = 0;
                st.roaming_in_flight = false;
                st.playing_since = None;
                st.pending_resume_position_ms = None;
                st.buffering_seq = st.buffering_seq.wrapping_add(1);
                st.playback.status = PlaybackStatus::Idle;
                st.playback.position_ms = 0;
                st.playback.error_message = None;
                (st.playback.clone(), finished)
            };
            commit_listening_session_nonfatal(&self.store, finished);
            (stop_res, snapshot)
        };
        self.emit(DaemonEvent::StateChanged(snapshot));
        stop_res
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let duration_ms = lock_unpoisoned(&self.shared).playback.duration_ms;
        let target = if duration_ms > 0 {
            position_ms.min(duration_ms)
        } else {
            position_ms
        };
        self.engine.seek(target)?;
        let snapshot = {
            let mut st = lock_unpoisoned(&self.shared);
            st.pending_resume_position_ms = None;
            st.playback.position_ms = target;
            st.playback.clone()
        };
        self.emit(DaemonEvent::StateChanged(snapshot));
        Ok(())
    }

    pub fn set_volume(&mut self, volume: f64) -> Result<()> {
        let clamped = clamp_volume(volume);
        self.engine.set_volume(clamped)?;
        let live_pos = self.engine.position_ms();
        let snapshot = {
            let mut st = lock_unpoisoned(&self.shared);
            st.playback.volume = clamped;
            st.playback.muted = clamped == 0.0;
            if matches!(
                st.playback.status,
                PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Buffering
            ) {
                st.playback.position_ms = live_pos;
            }
            st.playback.clone()
        };
        self.emit(DaemonEvent::StateChanged(snapshot));
        Ok(())
    }

    fn enter_ended_state(&mut self) {
        let snapshot = {
            let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
            bump_generation(&self.play_generation, &self.cancel_notify);
            let _ = self.engine.stop();
            let mut st = lock_unpoisoned(&self.shared);
            st.desired_playing = false;
            st.loaded_generation = None;
            st.recovery_attempts = 0;
            st.recovery_in_flight = false;
            st.roaming_in_flight = false;
            st.playing_since = None;
            st.pending_resume_position_ms = None;
            st.buffering_seq = st.buffering_seq.wrapping_add(1);
            st.playback.status = PlaybackStatus::Ended;
            st.playback.position_ms = st.playback.duration_ms;
            st.playback.clone()
        };
        self.persist_queue_snapshot();
        self.emit(DaemonEvent::StateChanged(snapshot));
    }

    pub async fn handle_audio_event(&mut self, event: AudioEvent) {
        let current_gen = self.current_generation();
        match event {
            AudioEvent::EndOfStream => {
                let (can_handle, queue_empty) = {
                    let st = lock_unpoisoned(&self.shared);
                    (
                        st.loaded_generation == Some(current_gen)
                            && !matches!(
                                st.playback.status,
                                PlaybackStatus::Idle
                                    | PlaybackStatus::Loading
                                    | PlaybackStatus::Recovering
                            ),
                        st.queue.is_empty(),
                    )
                };
                if !can_handle || queue_empty {
                    return;
                }
                {
                    let finished = lock_unpoisoned(&self.shared)
                        .take_qualified_listening_session(true);
                    commit_listening_session_nonfatal(&self.store, finished);
                }
                if let Some(next_idx) = self.next_index_on_eos() {
                    if let Some(cur) = self.current_index() {
                        self.push_history(cur);
                    }
                    let _ = self.play_at(next_idx).await;
                } else {
                    let roam_plan = {
                        let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
                        let mut st = lock_unpoisoned(&self.shared);
                        if st.roaming_active {
                            if st.roaming_in_flight {
                                None
                            } else {
                                let seed = st
                                    .playback
                                    .current_track
                                    .as_ref()
                                    .map(|t| t.id.bvid.trim().to_string())
                                    .filter(|s| !s.is_empty());
                                if let Some(seed_bvid) = seed {
                                    let generation =
                                        bump_generation(&self.play_generation, &self.cancel_notify);
                                    st.loaded_generation = None;
                                    st.roaming_in_flight = true;
                                    st.playing_since = None;
                                    st.pending_resume_position_ms = None;
                                    st.buffering_seq = st.buffering_seq.wrapping_add(1);
                                    st.playback.status = PlaybackStatus::Loading;
                                    st.playback.error_message = None;
                                    record_roaming_seen(&mut st, &seed_bvid);
                                    Some(Ok((
                                        generation,
                                        seed_bvid,
                                        st.playback.current_index,
                                        st.playback.clone(),
                                    )))
                                } else {
                                    Some(Err(()))
                                }
                            }
                        } else {
                            Some(Err(()))
                        }
                    };

                    match roam_plan {
                        None => {}
                        Some(Err(())) => {
                            self.enter_ended_state();
                        }
                        Some(Ok((generation, seed_bvid, cur_idx, snapshot))) => {
                            if let Some(cur) = cur_idx {
                                self.push_history(cur);
                            }
                            self.emit(DaemonEvent::StateChanged(snapshot));
                            let ctx = self.task_context();
                            tokio::spawn(async move {
                                spawn_roam_fetch(ctx, generation, seed_bvid).await;
                            });
                        }
                    }
                }
            }
            AudioEvent::Error(message) => {
                let live_pos = self.engine.position_ms();
                let plan = {
                    let mut st = lock_unpoisoned(&self.shared);
                    if st.loaded_generation != Some(current_gen) {
                        return;
                    }
                    if matches!(
                        st.playback.status,
                        PlaybackStatus::Idle | PlaybackStatus::Ended | PlaybackStatus::Error
                    ) {
                        return;
                    }
                    let Some(track) = st.playback.current_track.clone() else {
                        return;
                    };
                    if st.recovery_in_flight {
                        return;
                    }
                    if st
                        .playing_since
                        .is_some_and(|t| t.elapsed() >= HEALTHY_PLAYING_RESET_THRESHOLD)
                    {
                        st.recovery_attempts = 0;
                    }
                    st.playing_since = None;
                    st.loaded_generation = None;
                    st.buffering_seq = st.buffering_seq.wrapping_add(1);

                    if !st.desired_playing || st.recovery_attempts >= MAX_RECOVERY_ATTEMPTS {
                        st.pending_resume_position_ms = None;
                        Err(())
                    } else {
                        let pos_ms = if live_pos > 0 {
                            live_pos
                        } else {
                            st.playback.position_ms
                        };
                        if pos_ms >= RECOVERY_RESUME_MIN_POS_MS {
                            st.pending_resume_position_ms = Some((current_gen, pos_ms));
                        }
                        let attempt_idx = st.recovery_attempts;
                        st.recovery_attempts += 1;
                        st.recovery_in_flight = true;
                        st.playback.status = PlaybackStatus::Recovering;
                        st.playback.error_message = Some(message.clone());
                        Ok((track, attempt_idx, pos_ms, st.playback.clone()))
                    }
                };

                match plan {
                    Err(()) => {
                        tracing::warn!(
                            generation = current_gen,
                            error = %redact_sensitive(&message),
                            "playback error exhausted recovery budget"
                        );
                        self.task_context()
                            .transition_to_error(current_gen, "playback", message);
                    }
                    Ok((track, attempt_idx, pos_ms, snapshot)) => {
                        tracing::warn!(
                            generation = current_gen,
                            attempt = attempt_idx + 1,
                            max_attempts = MAX_RECOVERY_ATTEMPTS,
                            position_ms = pos_ms,
                            error = %redact_sensitive(&message),
                            "scheduling stream recovery after playback error"
                        );
                        self.emit(DaemonEvent::StateChanged(snapshot));
                        let ctx = self.task_context();
                        let delay = ctx.retry_backoffs[attempt_idx];
                        tokio::spawn(async move {
                            run_load_and_recover(ctx, current_gen, track, Some(delay)).await;
                        });
                    }
                }
            }
            AudioEvent::Buffering(percent) => {
                let (snapshot, watchdog_seq) = {
                    let mut st = lock_unpoisoned(&self.shared);
                    if st.loaded_generation != Some(current_gen) {
                        return;
                    }
                    if matches!(
                        st.playback.status,
                        PlaybackStatus::Idle
                            | PlaybackStatus::Ended
                            | PlaybackStatus::Error
                            | PlaybackStatus::Loading
                            | PlaybackStatus::Recovering
                    ) {
                        return;
                    }
                    let mut watchdog_seq = None;
                    if percent < 100 {
                        if st.playback.status == PlaybackStatus::Buffering {
                            return;
                        }
                        if st
                            .playing_since
                            .is_some_and(|t| t.elapsed() >= HEALTHY_PLAYING_RESET_THRESHOLD)
                        {
                            st.recovery_attempts = 0;
                        }
                        let should_watch =
                            st.desired_playing && st.playback.status != PlaybackStatus::Paused;
                        st.playback.status = PlaybackStatus::Buffering;
                        st.playing_since = None;
                        st.pause_listening_segment();
                        st.buffering_seq = st.buffering_seq.wrapping_add(1);
                        if should_watch {
                            watchdog_seq = Some(st.buffering_seq);
                        }
                    } else {
                        if st.playback.status != PlaybackStatus::Buffering {
                            return;
                        }
                        st.buffering_seq = st.buffering_seq.wrapping_add(1);
                        if st.desired_playing {
                            st.playback.status = PlaybackStatus::Playing;
                            st.playing_since = Some(Instant::now());
                            st.start_listening_segment();
                            st.consecutive_error_skips = 0;
                        } else {
                            st.playback.status = PlaybackStatus::Paused;
                        }
                    }
                    (st.playback.clone(), watchdog_seq)
                };
                self.emit(DaemonEvent::StateChanged(snapshot));
                if let Some(seq) = watchdog_seq {
                    let ctx = self.task_context();
                    tokio::spawn(async move {
                        run_buffering_watchdog(ctx, current_gen, seq).await;
                    });
                }
            }
            AudioEvent::DurationChanged(duration_ms) => {
                let snapshot = {
                    let mut st = lock_unpoisoned(&self.shared);
                    if st.loaded_generation != Some(current_gen) {
                        return;
                    }
                    if st.playback.duration_ms == duration_ms {
                        return;
                    }
                    st.playback.duration_ms = duration_ms;
                    st.playback.clone()
                };
                self.emit(DaemonEvent::StateChanged(snapshot));
            }
            AudioEvent::StateChanged(new_status) => {
                let (mut snapshot, resume_pos) = {
                    let mut st = lock_unpoisoned(&self.shared);
                    if st.loaded_generation != Some(current_gen) {
                        return;
                    }
                    if matches!(
                        st.playback.status,
                        PlaybackStatus::Loading | PlaybackStatus::Recovering
                    ) && (new_status == PlaybackStatus::Idle
                        || (new_status == PlaybackStatus::Paused && st.desired_playing))
                    {
                        return;
                    }
                    if st.playback.status == PlaybackStatus::Error
                        && new_status == PlaybackStatus::Idle
                    {
                        return;
                    }
                    if new_status == PlaybackStatus::Loading
                        && matches!(
                            st.playback.status,
                            PlaybackStatus::Recovering
                                | PlaybackStatus::Paused
                                | PlaybackStatus::Idle
                                | PlaybackStatus::Error
                                | PlaybackStatus::Ended
                        )
                    {
                        return;
                    }
                    let mut resume_pos = None;
                    if new_status == PlaybackStatus::Playing {
                        if !st.desired_playing || st.playback.current_track.is_none() {
                            return;
                        }
                        st.playing_since = Some(Instant::now());
                        st.start_listening_segment();
                        st.consecutive_error_skips = 0;
                        if st.playback.status == PlaybackStatus::Buffering {
                            st.buffering_seq = st.buffering_seq.wrapping_add(1);
                        }
                        if let Some((saved_gen, pos_ms)) = st.pending_resume_position_ms {
                            if saved_gen == current_gen {
                                st.pending_resume_position_ms = None;
                                resume_pos = Some(pos_ms);
                            }
                        }
                        if st.playback.status == PlaybackStatus::Playing
                            && st.playback.error_message.is_none()
                            && resume_pos.is_none()
                        {
                            return;
                        }
                        st.playback.status = PlaybackStatus::Playing;
                        st.playback.error_message = None;
                    } else {
                        st.playing_since = None;
                        st.pause_listening_segment();
                        if st.playback.status == PlaybackStatus::Buffering
                            && new_status != PlaybackStatus::Buffering
                        {
                            st.buffering_seq = st.buffering_seq.wrapping_add(1);
                        }
                        if st.playback.status == new_status {
                            return;
                        }
                        st.playback.status = new_status;
                    }
                    (st.playback.clone(), resume_pos)
                };
                if resume_pos.is_none()
                    && matches!(
                        snapshot.status,
                        PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Buffering
                    )
                {
                    let live_pos = self.engine.position_ms();
                    let mut st = lock_unpoisoned(&self.shared);
                    if self.is_current_generation(current_gen) {
                        st.playback.position_ms = live_pos;
                        snapshot = st.playback.clone();
                    }
                }
                if let Some(pos_ms) = resume_pos {
                    let _engine_guard = lock_unpoisoned(&self.engine_op_lock);
                    if self.is_current_generation(current_gen) {
                        let target = if snapshot.duration_ms > 0 {
                            pos_ms.min(snapshot.duration_ms)
                        } else {
                            pos_ms
                        };
                        match self.engine.seek(target) {
                            Ok(()) => {
                                tracing::info!(
                                    generation = current_gen,
                                    position_ms = target,
                                    "restored playback position after stream recovery"
                                );
                                let mut st = lock_unpoisoned(&self.shared);
                                if self.is_current_generation(current_gen) {
                                    st.playback.position_ms = target;
                                    snapshot = st.playback.clone();
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    generation = current_gen,
                                    position_ms = target,
                                    error = %redact_sensitive(&err.to_string()),
                                    "failed to seek back to breakpoint after stream recovery"
                                );
                            }
                        }
                    }
                }
                self.emit(DaemonEvent::StateChanged(snapshot));
            }
        }
    }

    pub fn register_client(&mut self, bus_name: &str, multi: bool) -> Option<String> {
        let vis_before = self.clients.has_visualizer_subscribers();
        let evicted = self.clients.register(bus_name, multi);
        let vis_after = self.clients.has_visualizer_subscribers();
        if vis_before != vis_after {
            self.engine.set_visualizer_active(vis_after);
        }
        if let Some(ref target) = evicted {
            self.emit(DaemonEvent::SessionReplaced {
                target_bus_name: target.clone(),
            });
        }
        evicted
    }

    pub fn unregister_client(&mut self, bus_name: &str) -> bool {
        let disabled = self.clients.unregister(bus_name);
        if disabled {
            self.engine.set_visualizer_active(false);
        }
        disabled
    }

    pub fn set_client_visualizer(&mut self, bus_name: &str, active: bool) -> Option<bool> {
        let flipped = self.clients.set_visualizer(bus_name, active);
        if let Some(new_active) = flipped {
            self.engine.set_visualizer_active(new_active);
        }
        flipped
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn update_config(&mut self, config: AppConfig) -> Result<()> {
        let toml_text = toml::to_string_pretty(&config)
            .map_err(|err| BiliError::Config(format!("failed to serialize config: {err}")))?;
        write_atomic_file(&self.paths.config_dir, &self.paths.config_file(), toml_text.as_bytes())?;
        let preferred_quality = config.preferred_quality;
        self.config = config;
        lock_unpoisoned(&self.shared).preferred_quality = preferred_quality;
        Ok(())
    }

    pub async fn search(&self, keyword: &str, page: u32, page_size: u32) -> Result<Vec<Track>> {
        let limit = page_size.clamp(MIN_SEARCH_PAGE_SIZE, MAX_SEARCH_PAGE_SIZE) as usize;
        let mut results = self.resolver.search(keyword, page.max(1)).await?;
        results.truncate(limit);
        Ok(results)
    }

    pub async fn video_details(&self, bvid: &str) -> Result<(Track, Vec<PageInfo>)> {
        self.resolver.video_details(bvid).await
    }

    pub async fn fetch_toplist(&self) -> Result<Vec<Track>> {
        self.resolver.fetch_toplist().await
    }

    pub async fn fetch_region_rcmd(&self, page: u32, count: u32) -> Result<Vec<Track>> {
        self.resolver.fetch_region_rcmd(page, count).await
    }

    pub fn fav_uid(&self) -> Result<i64> {
        if !self.auth_status.logged_in {
            return Err(BiliError::NotAuthenticated(
                "login required to access favorites".into(),
            ));
        }
        let raw = self.auth_status.uid.as_deref().unwrap_or("").trim();
        raw.parse::<i64>()
            .ok()
            .filter(|&id| id > 0)
            .ok_or_else(|| {
                BiliError::NotAuthenticated("authenticated session missing valid uid".into())
            })
    }

    pub async fn fetch_fav_folders(&self) -> Result<Vec<FavFolder>> {
        let uid = self.fav_uid()?;
        self.resolver.fetch_fav_folders(uid).await
    }

    pub async fn fetch_fav_items(
        &self,
        folder: &FavFolder,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<Track>, bool)> {
        self.resolver.fetch_fav_items(folder, page, page_size).await
    }

    pub fn resolve_roam_seed(&self, seed_bvid: &str) -> Result<String> {
        let trimmed = seed_bvid.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
        lock_unpoisoned(&self.shared)
            .playback
            .current_track
            .as_ref()
            .map(|t| t.id.bvid.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                BiliError::InvalidArgument("seed bvid required when no track is active".into())
            })
    }

    pub async fn apply_roam_tracks(
        &mut self,
        seed_bvid: &str,
        related: Vec<Track>,
    ) -> Result<Vec<Track>> {
        let (new_tracks, autoplay_index) = {
            let mut st = lock_unpoisoned(&self.shared);
            st.roaming_active = true;
            record_roaming_seen(&mut st, seed_bvid);
            let new_tracks = dedup_roam_tracks(&mut st, related);
            if new_tracks.is_empty() {
                (new_tracks, None)
            } else {
                let first_new_idx = st.queue.len();
                st.queue.extend(new_tracks.iter().cloned());
                let should_autoplay = matches!(
                    st.playback.status,
                    PlaybackStatus::Idle | PlaybackStatus::Ended
                ) && !st.desired_playing;
                (new_tracks, should_autoplay.then_some(first_new_idx))
            }
        };

        if !new_tracks.is_empty() {
            self.persist_queue_snapshot();
            self.emit_queue_changed();
            if let Some(idx) = autoplay_index {
                self.play_at(idx).await?;
            }
        }
        Ok(new_tracks)
    }

    pub async fn start_roam(&mut self, seed_bvid: &str) -> Result<Vec<Track>> {
        let seed = self.resolve_roam_seed(seed_bvid)?;
        let related = self.resolver.fetch_related_tracks(&seed).await?;
        self.apply_roam_tracks(&seed, related).await
    }

    pub fn list_playlists(&self) -> Result<Vec<Playlist>> {
        lock_unpoisoned(&self.store).list_playlists()
    }

    pub fn create_playlist(&self, name: &str) -> Result<Playlist> {
        let playlist = lock_unpoisoned(&self.store).create_playlist(name)?;
        self.emit(DaemonEvent::PlaylistChanged);
        Ok(playlist)
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> Result<()> {
        lock_unpoisoned(&self.store).delete_playlist(playlist_id)?;
        self.emit(DaemonEvent::PlaylistChanged);
        Ok(())
    }

    pub fn rename_playlist(&self, playlist_id: i64, new_name: &str) -> Result<Playlist> {
        let updated = lock_unpoisoned(&self.store).rename_playlist(playlist_id, new_name)?;
        self.emit(DaemonEvent::PlaylistChanged);
        Ok(updated)
    }

    pub fn move_track_between_playlists(
        &self,
        from_playlist_id: i64,
        to_playlist_id: i64,
        track: &Track,
    ) -> Result<bool> {
        let inserted = lock_unpoisoned(&self.store).move_track_between_playlists(
            from_playlist_id,
            to_playlist_id,
            track,
        )?;
        self.emit(DaemonEvent::PlaylistChanged);
        Ok(inserted)
    }

    pub fn list_saved_collections(&self) -> Result<Vec<BiliCollection>> {
        lock_unpoisoned(&self.store).list_saved_collections()
    }

    pub fn toggle_saved_collection(&self, collection: &BiliCollection) -> Result<bool> {
        let saved = lock_unpoisoned(&self.store).toggle_saved_collection(collection)?;
        self.emit(DaemonEvent::PlaylistChanged);
        Ok(saved)
    }

    pub fn remove_saved_collection(&self, collection_id: &str) -> Result<bool> {
        let removed = lock_unpoisoned(&self.store).remove_saved_collection(collection_id)?;
        if removed {
            self.emit(DaemonEvent::PlaylistChanged);
        }
        Ok(removed)
    }

    pub fn playlist_tracks(&self, playlist_id: i64) -> Result<Vec<Track>> {
        lock_unpoisoned(&self.store).playlist_tracks(playlist_id)
    }

    pub fn add_to_playlist(&self, playlist_id: i64, track: &Track) -> Result<bool> {
        let inserted = lock_unpoisoned(&self.store).add_to_playlist(playlist_id, track)?;
        if inserted {
            self.emit(DaemonEvent::PlaylistChanged);
        }
        Ok(inserted)
    }

    pub fn remove_from_playlist(&self, playlist_id: i64, bvid: &str, cid: &str) -> Result<bool> {
        let removed =
            lock_unpoisoned(&self.store).remove_from_playlist(playlist_id, bvid, cid)?;
        if removed {
            self.emit(DaemonEvent::PlaylistChanged);
        }
        Ok(removed)
    }

    pub fn toggle_like(&self, track: &Track) -> Result<bool> {
        let liked = lock_unpoisoned(&self.store).toggle_like(track)?;
        self.emit(DaemonEvent::PlaylistChanged);
        Ok(liked)
    }

    pub fn is_liked(&self, bvid: &str, cid: &str) -> Result<bool> {
        lock_unpoisoned(&self.store).is_liked(bvid, cid)
    }

    pub fn get_history(&self, limit: usize) -> Result<Vec<Track>> {
        lock_unpoisoned(&self.store).get_history(limit)
    }

    pub fn get_listening_stats(&self) -> Result<ListeningStats> {
        let mut stats = lock_unpoisoned(&self.store).get_listening_stats_now()?;
        let live_ms = lock_unpoisoned(&self.shared).live_listening_ms();
        stats.total_listened_ms = stats.total_listened_ms.saturating_add(live_ms);
        Ok(stats)
    }

    pub fn set_lyric_offset(&mut self, offset_ms: i64) -> Result<()> {
        let track = lock_unpoisoned(&self.shared)
            .playback
            .current_track
            .clone()
            .ok_or_else(|| {
                BiliError::InvalidArgument("no active track to adjust lyric offset".into())
            })?;
        lock_unpoisoned(&self.store).set_lyric_offset(&track.id.bvid, &track.id.cid, offset_ms)?;
        let updated = {
            let mut st = lock_unpoisoned(&self.shared);
            if let Some(ref mut doc) = st.current_lyrics {
                doc.offset_ms = offset_ms;
            }
            st.current_lyrics.clone()
        };
        self.emit(DaemonEvent::LyricsChanged(updated));
        Ok(())
    }

    pub fn auth_status(&self) -> AuthStatus {
        self.auth_status.clone()
    }

    pub fn auth_epoch(&self) -> u64 {
        self.auth_epoch
    }

    pub fn set_restore_abort(&mut self, handle: tokio::task::AbortHandle) {
        self.restore_abort = Some(handle);
    }

    pub fn bump_auth_epoch(&mut self) -> u64 {
        self.auth_epoch = self.auth_epoch.wrapping_add(1);
        if let Some(handle) = self.restore_abort.take() {
            handle.abort();
        }
        self.auth_epoch
    }

    pub fn set_auth_status(&mut self, status: AuthStatus) {
        self.auth_status = status.clone();
        self.emit(DaemonEvent::LoginStateChanged(status));
    }

    pub fn set_auth_status_if_epoch(&mut self, expected_epoch: u64, status: AuthStatus) -> bool {
        if self.auth_epoch != expected_epoch {
            return false;
        }
        self.set_auth_status(status);
        true
    }

    pub fn emit_error(&self, category: impl Into<String>, message: impl Into<String>) {
        self.emit(DaemonEvent::ErrorOccurred {
            category: category.into(),
            message: message.into(),
        });
    }

    pub async fn restore_session(&mut self) -> Result<AuthStatus> {
        let player_epoch = self.auth_epoch;
        let auth_epoch = self.auth.auth_epoch();
        match self.auth.restore_session_for_epoch(auth_epoch).await? {
            Some(status) => {
                let _ = self.set_auth_status_if_epoch(player_epoch, status.clone());
                Ok(status)
            }
            None => Ok(self.auth_status.clone()),
        }
    }

    pub async fn start_qr_login(&self) -> Result<QrLoginInfo> {
        self.auth.generate().await
    }

    pub async fn poll_qr_login(&mut self, qrcode_key: &str) -> Result<QrPollStatus> {
        let poll_status = self.auth.poll(qrcode_key).await?;
        if poll_status == QrPollStatus::Success {
            let new_epoch = self.bump_auth_epoch();
            let auth_epoch = self.auth.auth_epoch();
            let refreshed = match self.auth.restore_session_for_epoch(auth_epoch).await {
                Ok(Some(status)) => status,
                Ok(None) => return Ok(poll_status),
                Err(err) => AuthStatus {
                    logged_in: true,
                    degraded_reason: Some(err.to_string()),
                    ..AuthStatus::default()
                },
            };
            let _ = self.set_auth_status_if_epoch(new_epoch, refreshed);
        }
        Ok(poll_status)
    }

    pub async fn start_sms_login(&self, country_cid: &str, phone: &str) -> Result<String> {
        self.sms_auth.send_sms_code(country_cid, phone).await
    }

    pub async fn submit_sms_code(
        &mut self,
        country_cid: &str,
        phone: &str,
        code: &str,
        captcha_key: &str,
    ) -> Result<AuthStatus> {
        let status = self
            .sms_auth
            .submit_sms(country_cid, phone, code, captcha_key)
            .await?;
        self.bump_auth_epoch();
        self.set_auth_status(status.clone());
        Ok(status)
    }

    pub async fn logout(&mut self) -> Result<()> {
        self.auth.logout().await?;
        self.bump_auth_epoch();
        self.set_auth_status(AuthStatus::default());
        Ok(())
    }

    pub fn visualizer_rx(&self) -> watch::Receiver<VisualizerFrame> {
        self.engine.visualizer_rx()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.event_tx.subscribe()
    }
}

fn save_queue_snapshot_from_shared(
    shared: &Arc<Mutex<SharedState>>,
    store: &Arc<Mutex<LibraryStore>>,
    engine: &Arc<dyn AudioEngine>,
) {
    let snapshot = {
        let st = lock_unpoisoned(shared);
        let position_ms = if matches!(
            st.playback.status,
            PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Buffering
        ) {
            engine.position_ms()
        } else {
            st.playback.position_ms
        };
        QueueSnapshot {
            items: st.queue.clone(),
            current_index: st.playback.current_index,
            position_ms,
            play_mode: st.playback.play_mode,
        }
    };
    if let Err(err) = lock_unpoisoned(store).save_queue_snapshot(&snapshot) {
        tracing::warn!(error = %err, "failed to persist queue snapshot");
    }
}

fn record_history_nonfatal(store: &Arc<Mutex<LibraryStore>>, track: &Track) {
    if let Err(err) = lock_unpoisoned(store).record_history(track) {
        tracing::warn!(
            error = %err,
            bvid = %track.id.bvid,
            "failed to record play history"
        );
    }
}

fn record_roaming_seen(st: &mut SharedState, bvid: &str) {
    let trimmed = bvid.trim();
    if trimmed.is_empty() {
        return;
    }
    if st.roaming_seen.insert(trimmed.to_string()) {
        st.roaming_seen_order.push_back(trimmed.to_string());
        while st.roaming_seen_order.len() > MAX_ROAMING_SEEN {
            if let Some(evicted) = st.roaming_seen_order.pop_front() {
                st.roaming_seen.remove(&evicted);
            }
        }
    }
}

fn dedup_roam_tracks(st: &mut SharedState, candidates: Vec<Track>) -> Vec<Track> {
    let queue_bvids: HashSet<String> = st
        .queue
        .iter()
        .map(|t| t.id.bvid.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mut accepted = Vec::new();
    for track in candidates {
        let bvid = track.id.bvid.trim();
        if bvid.is_empty() || queue_bvids.contains(bvid) || st.roaming_seen.contains(bvid) {
            continue;
        }
        record_roaming_seen(st, bvid);
        accepted.push(track);
    }
    accepted
}

fn start_playback_tasks(
    ctx: TaskContext,
    generation: u64,
    track: Track,
    snapshot: PlaybackState,
) {
    save_queue_snapshot_from_shared(&ctx.shared, &ctx.store, &ctx.engine);
    let has_cid = !track.id.cid.trim().is_empty();
    if has_cid {
        record_history_nonfatal(&ctx.store, &track);
    }
    let (items, current_index) = {
        let st = lock_unpoisoned(&ctx.shared);
        (st.queue.clone(), st.playback.current_index)
    };
    ctx.emit(DaemonEvent::QueueChanged {
        items,
        current_index,
    });
    ctx.emit(DaemonEvent::MetadataChanged {
        track: Some(track.clone()),
        cover_path: None,
    });
    ctx.emit(DaemonEvent::LyricsChanged(None));
    ctx.emit(DaemonEvent::StateChanged(snapshot));

    if !track.cover_url.is_empty() {
        let cover_ctx = ctx.clone();
        let cover_track = track.clone();
        tokio::spawn(async move {
            spawn_cover_fetch(cover_ctx, generation, cover_track).await;
        });
    }

    if has_cid {
        let lyrics_ctx = ctx.clone();
        let lyrics_track = track.clone();
        tokio::spawn(async move {
            spawn_lyrics_fetch(lyrics_ctx, generation, lyrics_track).await;
        });
    }

    tokio::spawn(async move {
        run_load_and_recover(ctx, generation, track, None).await;
    });
}

async fn spawn_cover_fetch(ctx: TaskContext, generation: u64, track: Track) {
    let Ok(path) = ctx.covers.ensure_cached(&track.cover_url).await else {
        return;
    };
    let latest_track = {
        let mut st = lock_unpoisoned(&ctx.shared);
        if !ctx.is_current(generation) {
            return;
        }
        st.current_cover = Some((generation, path.clone()));
        st.playback.current_track.clone().unwrap_or(track)
    };
    ctx.emit(DaemonEvent::MetadataChanged {
        track: Some(latest_track),
        cover_path: Some(path),
    });
}

async fn spawn_lyrics_fetch(ctx: TaskContext, generation: u64, track: Track) {
    let offset_ms = match lock_unpoisoned(&ctx.store).get_lyric_offset(&track.id.bvid, &track.id.cid)
    {
        Ok(offset) => offset,
        Err(err) => {
            tracing::warn!(error = %err, "failed to read lyric offset");
            0
        }
    };
    let mut fetched = match ctx.lyrics.get_lyrics(&track, offset_ms).await {
        Ok(doc) => doc,
        Err(err) => {
            tracing::warn!(error = %err, bvid = %track.id.bvid, "failed to fetch lyrics");
            None
        }
    };
    {
        let mut st = lock_unpoisoned(&ctx.shared);
        if !ctx.is_current(generation) {
            return;
        }
        if let Some(ref mut doc) = fetched {
            match lock_unpoisoned(&ctx.store).get_lyric_offset(&track.id.bvid, &track.id.cid) {
                Ok(latest_offset) => doc.offset_ms = latest_offset,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to re-read lyric offset");
                }
            }
        }
        st.current_lyrics = fetched.clone();
    }
    ctx.emit(DaemonEvent::LyricsChanged(fetched));
}

fn finish_roam_ended(ctx: &TaskContext, generation: u64) {
    let snapshot = {
        let _engine_guard = lock_unpoisoned(&ctx.engine_op_lock);
        let mut st = lock_unpoisoned(&ctx.shared);
        if !ctx.is_current(generation) || !st.roaming_in_flight {
            return;
        }
        st.roaming_in_flight = false;
        st.desired_playing = false;
        st.loaded_generation = None;
        st.recovery_attempts = 0;
        st.recovery_in_flight = false;
        st.playing_since = None;
        st.pending_resume_position_ms = None;
        st.buffering_seq = st.buffering_seq.wrapping_add(1);
        st.playback.status = PlaybackStatus::Ended;
        st.playback.position_ms = st.playback.duration_ms;
        let _ = ctx.engine.stop();
        st.playback.clone()
    };
    save_queue_snapshot_from_shared(&ctx.shared, &ctx.store, &ctx.engine);
    ctx.emit(DaemonEvent::StateChanged(snapshot));
}

async fn spawn_roam_fetch(ctx: TaskContext, generation: u64, seed_bvid: String) {
    let related = match ctx.resolver.fetch_related_tracks(&seed_bvid).await {
        Ok(tracks) => tracks,
        Err(err) => {
            tracing::warn!(
                error = %err,
                seed_bvid = %seed_bvid,
                "roaming fetch failed; entering ended state"
            );
            finish_roam_ended(&ctx, generation);
            return;
        }
    };

    let next_plan = {
        let _engine_guard = lock_unpoisoned(&ctx.engine_op_lock);
        let mut st = lock_unpoisoned(&ctx.shared);
        if !ctx.is_current(generation) || !st.roaming_in_flight {
            return;
        }
        let new_tracks = if st.roaming_active {
            dedup_roam_tracks(&mut st, related)
        } else {
            Vec::new()
        };
        if new_tracks.is_empty() {
            None
        } else {
            let first_new_idx = st.queue.len();
            let next_track = new_tracks[0].clone();
            st.queue.extend(new_tracks);
            st.roaming_in_flight = false;
            st.desired_playing = true;
            st.loaded_generation = None;
            st.recovery_attempts = 0;
            st.recovery_in_flight = false;
            st.current_cover = None;
            st.current_lyrics = None;
            st.playing_since = None;
            st.pending_resume_position_ms = None;
            st.buffering_seq = st.buffering_seq.wrapping_add(1);
            st.playback.status = PlaybackStatus::Loading;
            st.playback.current_index = Some(first_new_idx);
            st.playback.current_track = Some(next_track.clone());
            st.playback.position_ms = 0;
            st.playback.duration_ms = next_track.duration_secs.saturating_mul(1000);
            st.playback.error_message = None;
            let _ = ctx.engine.stop();
            Some((next_track, st.playback.clone()))
        }
    };

    match next_plan {
        None => finish_roam_ended(&ctx, generation),
        Some((next_track, snapshot)) => {
            start_playback_tasks(ctx, generation, next_track, snapshot);
        }
    }
}

fn select_stream_url_for_attempt(stream: &ResolvedStream, attempt: usize) -> &str {
    let mut urls: Vec<&str> = Vec::with_capacity(1 + stream.backup_urls.len());
    if !stream.url.trim().is_empty() {
        urls.push(stream.url.as_str());
    }
    for backup in &stream.backup_urls {
        let trimmed = backup.trim();
        if !trimmed.is_empty() && !urls.contains(&trimmed) {
            urls.push(trimmed);
        }
    }
    if urls.is_empty() {
        return stream.url.as_str();
    }
    urls[attempt % urls.len()]
}

fn extract_url_host(url: &str) -> &str {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("")
}

async fn run_load_and_recover(
    ctx: TaskContext,
    generation: u64,
    mut track: Track,
    mut pending_delay: Option<Duration>,
) {
    loop {
        if let Some(delay) = pending_delay.take() {
            let cancelled = ctx.cancel_notify.notified();
            tokio::pin!(cancelled);
            cancelled.as_mut().enable();
            let active = {
                let st = lock_unpoisoned(&ctx.shared);
                ctx.is_current(generation) && st.desired_playing
            };
            if !active {
                return;
            }
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = &mut cancelled => {
                    return;
                }
            }
        }

        let preferred_quality = {
            let st = lock_unpoisoned(&ctx.shared);
            if !ctx.is_current(generation) || !st.desired_playing {
                return;
            }
            st.preferred_quality
        };

        let resolved = if track.id.cid.trim().is_empty() {
            let Some(details_timed) = run_with_load_timeout(
                &ctx,
                generation,
                ctx.resolver.video_details(&track.id.bvid),
            )
            .await
            else {
                return;
            };
            let details_res = match details_timed {
                Ok(res) => res,
                Err(()) => {
                    tracing::warn!(
                        generation,
                        bvid = %track.id.bvid,
                        timeout_ms = ctx.load_timeout.as_millis() as u64,
                        "video details resolution timed out"
                    );
                    Err(BiliError::Network("加载音频流超时".into()))
                }
            };
            match details_res {
                Ok((details, pages)) => {
                    let first_page = pages.first();
                    let resolved_cid = first_page
                        .map(|p| p.cid.trim())
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            let c = details.id.cid.trim();
                            (!c.is_empty()).then_some(c)
                        });
                    if let Some(cid_str) = resolved_cid {
                        let events = {
                            let mut st = lock_unpoisoned(&ctx.shared);
                            if !ctx.is_current(generation) || !st.desired_playing {
                                return;
                            }
                            track.id.cid = cid_str.to_string();
                            if track.duration_secs == 0 {
                                track.duration_secs = first_page
                                    .map(|p| p.duration_secs)
                                    .filter(|&d| d > 0)
                                    .unwrap_or(details.duration_secs);
                            }
                            if track.page_count <= 1 && details.page_count > 1 {
                                track.page_count = details.page_count;
                            }
                            if track.part_title.is_none() && details.part_title.is_some() {
                                track.part_title = details.part_title;
                            }
                            st.playback.current_track = Some(track.clone());
                            if st.playback.duration_ms == 0 && track.duration_secs > 0 {
                                st.playback.duration_ms = track.duration_secs.saturating_mul(1000);
                            }
                            if let Some(idx) = st.playback.current_index {
                                if let Some(item) = st.queue.get_mut(idx) {
                                    if item.id.bvid == track.id.bvid
                                        && item.id.cid.trim().is_empty()
                                    {
                                        *item = track.clone();
                                    }
                                }
                            }
                            let cover_path = st
                                .current_cover
                                .as_ref()
                                .filter(|(g, _)| *g == generation)
                                .map(|(_, p)| p.clone());
                            (
                                st.queue.clone(),
                                st.playback.current_index,
                                st.playback.clone(),
                                cover_path,
                            )
                        };
                        save_queue_snapshot_from_shared(&ctx.shared, &ctx.store, &ctx.engine);
                        record_history_nonfatal(&ctx.store, &track);
                        ctx.emit(DaemonEvent::QueueChanged {
                            items: events.0,
                            current_index: events.1,
                        });
                        ctx.emit(DaemonEvent::StateChanged(events.2));
                        ctx.emit(DaemonEvent::MetadataChanged {
                            track: Some(track.clone()),
                            cover_path: events.3,
                        });
                        let lyrics_ctx = ctx.clone();
                        let lyrics_track = track.clone();
                        tokio::spawn(async move {
                            spawn_lyrics_fetch(lyrics_ctx, generation, lyrics_track).await;
                        });
                        match resolve_stream_with_timeout(
                            &ctx,
                            generation,
                            &track.id.bvid,
                            &track.id.cid,
                            preferred_quality,
                        )
                        .await
                        {
                            Some(res) => res,
                            None => return,
                        }
                    } else {
                        Err(BiliError::Upstream(format!(
                            "video {} has no playable cid",
                            track.id.bvid
                        )))
                    }
                }
                Err(err) => Err(err),
            }
        } else {
            match resolve_stream_with_timeout(
                &ctx,
                generation,
                &track.id.bvid,
                &track.id.cid,
                preferred_quality,
            )
            .await
            {
                Some(res) => res,
                None => return,
            }
        };

        let err = match resolved {
            Ok(stream) => {
                let engine_guard = lock_unpoisoned(&ctx.engine_op_lock);
                let active_attempt = {
                    let mut st = lock_unpoisoned(&ctx.shared);
                    if !ctx.is_current(generation) || !st.desired_playing {
                        None
                    } else {
                        st.recovery_in_flight = false;
                        st.loaded_generation = Some(generation);
                        Some(st.recovery_attempts)
                    }
                };
                let Some(attempt_idx) = active_attempt else {
                    return;
                };

                let chosen_url = select_stream_url_for_attempt(&stream, attempt_idx);
                tracing::debug!(
                    generation,
                    attempt = attempt_idx,
                    host = %extract_url_host(chosen_url),
                    backup_count = stream.backup_urls.len(),
                    "loading audio stream candidate"
                );
                match ctx.engine.load_and_play(chosen_url, &stream.headers) {
                    Ok(()) => return,
                    Err(err) => {
                        let mut st = lock_unpoisoned(&ctx.shared);
                        if ctx.is_current(generation) {
                            if st.recovery_in_flight {
                                return;
                            }
                            st.loaded_generation = None;
                        }
                        drop(st);
                        drop(engine_guard);
                        err
                    }
                }
            }
            Err(err) => err,
        };

        let retryable = is_retryable_error(&err);
        let category = error_category(&err);
        let message = err.to_string();

        let next_step = {
            let mut st = lock_unpoisoned(&ctx.shared);
            if !ctx.is_current(generation) || !st.desired_playing {
                return;
            }
            st.recovery_in_flight = false;
            st.loaded_generation = None;
            st.playing_since = None;

            if !retryable || st.recovery_attempts >= MAX_RECOVERY_ATTEMPTS {
                None
            } else {
                let attempt_idx = st.recovery_attempts;
                st.recovery_attempts += 1;
                st.recovery_in_flight = true;
                st.playback.status = PlaybackStatus::Recovering;
                st.playback.error_message = Some(message.clone());
                Some((attempt_idx, ctx.retry_backoffs[attempt_idx], st.playback.clone()))
            }
        };

        match next_step {
            None => {
                tracing::warn!(
                    generation,
                    bvid = %track.id.bvid,
                    category,
                    error = %redact_sensitive(&message),
                    "stream load/recovery failed permanently"
                );
                ctx.transition_to_error(generation, category, message);
                return;
            }
            Some((attempt_idx, delay, snapshot)) => {
                tracing::warn!(
                    generation,
                    bvid = %track.id.bvid,
                    attempt = attempt_idx + 1,
                    max_attempts = MAX_RECOVERY_ATTEMPTS,
                    delay_ms = delay.as_millis() as u64,
                    error = %redact_sensitive(&message),
                    "retrying stream resolution/load"
                );
                ctx.emit(DaemonEvent::StateChanged(snapshot));
                pending_delay = Some(delay);
            }
        }
    }
}

async fn run_with_load_timeout<T, F>(
    ctx: &TaskContext,
    generation: u64,
    fut: F,
) -> Option<std::result::Result<T, ()>>
where
    F: std::future::Future<Output = T>,
{
    let cancelled = ctx.cancel_notify.notified();
    tokio::pin!(cancelled);
    cancelled.as_mut().enable();
    if !ctx.is_current(generation) {
        return None;
    }
    tokio::select! {
        res = tokio::time::timeout(ctx.load_timeout, fut) => {
            if !ctx.is_current(generation) {
                return None;
            }
            Some(res.map_err(|_| ()))
        }
        () = &mut cancelled => None,
    }
}

async fn resolve_stream_with_timeout(
    ctx: &TaskContext,
    generation: u64,
    bvid: &str,
    cid: &str,
    preferred: AudioQuality,
) -> Option<Result<ResolvedStream>> {
    match run_with_load_timeout(
        ctx,
        generation,
        ctx.resolver.resolve_audio_stream(bvid, cid, preferred),
    )
    .await?
    {
        Ok(res) => Some(res),
        Err(()) => {
            tracing::warn!(
                generation,
                bvid = %bvid,
                cid = %cid,
                timeout_ms = ctx.load_timeout.as_millis() as u64,
                "audio stream resolution timed out"
            );
            Some(Err(BiliError::Network("加载音频流超时".into())))
        }
    }
}

async fn run_buffering_watchdog(ctx: TaskContext, generation: u64, seq: u64) {
    {
        let cancelled = ctx.cancel_notify.notified();
        tokio::pin!(cancelled);
        cancelled.as_mut().enable();
        {
            let st = lock_unpoisoned(&ctx.shared);
            if !ctx.is_current(generation)
                || st.buffering_seq != seq
                || !st.desired_playing
                || st.playback.status != PlaybackStatus::Buffering
            {
                return;
            }
        }

        tokio::select! {
            () = tokio::time::sleep(ctx.buffering_timeout) => {}
            () = &mut cancelled => return,
        }
    }

    let plan = {
        let _engine_guard = lock_unpoisoned(&ctx.engine_op_lock);
        let live_pos = ctx.engine.position_ms();
        let plan = {
            let mut st = lock_unpoisoned(&ctx.shared);
            if !ctx.is_current(generation)
                || st.buffering_seq != seq
                || !st.desired_playing
                || st.playback.status != PlaybackStatus::Buffering
                || st.recovery_in_flight
            {
                return;
            }

            st.buffering_seq = st.buffering_seq.wrapping_add(1);
            st.playing_since = None;
            st.loaded_generation = None;

            let track = st.playback.current_track.clone();
            match track {
                Some(track) if st.recovery_attempts < MAX_RECOVERY_ATTEMPTS => {
                    let pos_ms = if live_pos > 0 {
                        live_pos
                    } else {
                        st.playback.position_ms
                    };
                    if pos_ms >= RECOVERY_RESUME_MIN_POS_MS {
                        st.pending_resume_position_ms = Some((generation, pos_ms));
                    }
                    let attempt_idx = st.recovery_attempts;
                    st.recovery_attempts += 1;
                    st.recovery_in_flight = true;
                    st.playback.status = PlaybackStatus::Recovering;
                    st.playback.error_message = Some("缓冲超时".to_string());
                    Ok((track, attempt_idx, pos_ms, st.playback.clone()))
                }
                _ => {
                    st.desired_playing = false;
                    st.pending_resume_position_ms = None;
                    st.playback.status = PlaybackStatus::Error;
                    st.playback.error_message = Some("缓冲超时".to_string());
                    Err(st.playback.clone())
                }
            }
        };
        let _ = ctx.engine.stop();
        plan
    };

    match plan {
        Err(snapshot) => {
            tracing::warn!(
                generation,
                timeout_ms = ctx.buffering_timeout.as_millis() as u64,
                "buffering timed out after exhausting recovery budget"
            );
            ctx.emit(DaemonEvent::StateChanged(snapshot));
            ctx.emit(DaemonEvent::ErrorOccurred {
                category: "network".to_string(),
                message: "缓冲超时".to_string(),
            });
        }
        Ok((track, attempt_idx, pos_ms, snapshot)) => {
            tracing::warn!(
                generation,
                attempt = attempt_idx + 1,
                max_attempts = MAX_RECOVERY_ATTEMPTS,
                position_ms = pos_ms,
                timeout_ms = ctx.buffering_timeout.as_millis() as u64,
                "buffering timed out; scheduling stream recovery"
            );
            ctx.emit(DaemonEvent::StateChanged(snapshot));
            let delay = ctx.retry_backoffs[attempt_idx];
            run_load_and_recover(ctx, generation, track, Some(delay)).await;
        }
    }
}

fn bump_generation(play_generation: &AtomicU64, cancel_notify: &Notify) -> u64 {
    let next = play_generation.fetch_add(1, Ordering::AcqRel) + 1;
    cancel_notify.notify_waiters();
    next
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn remap_moved_index(cur: usize, from: usize, to: usize) -> usize {
    if cur == from {
        to
    } else if from < cur && cur <= to {
        cur - 1
    } else if to <= cur && cur < from {
        cur + 1
    } else {
        cur
    }
}

fn pick_shuffle_index(len: usize, current: Option<usize>) -> usize {
    if len <= 1 {
        return 0;
    }
    let mut bytes = [0u8; 8];
    let raw = if getrandom::getrandom(&mut bytes).is_ok() {
        u64::from_le_bytes(bytes)
    } else {
        return current.map_or(0, |c| (c + 1) % len);
    };

    if let Some(cur) = current.filter(|&c| c < len) {
        let offset = (raw % ((len - 1) as u64)) as usize;
        if offset >= cur { offset + 1 } else { offset }
    } else {
        (raw % (len as u64)) as usize
    }
}

fn is_retryable_error(err: &BiliError) -> bool {
    matches!(
        err,
        BiliError::Network(_) | BiliError::Upstream(_) | BiliError::Playback(_)
    )
}

fn error_category(err: &BiliError) -> &'static str {
    match err {
        BiliError::ChargeOnlyPreview(_) => "charge_only",
        BiliError::RiskControl(_) => "risk_control",
        BiliError::NotAuthenticated(_) => "auth",
        BiliError::Network(_) => "network",
        BiliError::Upstream(_) => "upstream",
        BiliError::Playback(_) => "playback",
        BiliError::Config(_) => "config",
        BiliError::Keyring(_) => "keyring",
        _ => "internal",
    }
}

fn write_atomic_file(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let seq = NEXT_CONFIG_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".config.{}.{seq}.tmp", std::process::id()));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;

    let write_res = file
        .write_all(bytes)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all());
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
    use std::collections::VecDeque;
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use bilitune_core::bili::client::BiliHeaders;
    use bilitune_core::models::{Artist, TrackId};

    fn mock_track(bvid: &str) -> Track {
        mock_track_with_cid(bvid, "1")
    }

    fn mock_track_with_cid(bvid: &str, cid: &str) -> Track {
        Track {
            id: TrackId::new(bvid, cid),
            title: format!("Title {bvid}"),
            artist: Artist {
                id: Some("42".into()),
                name: "Artist".into(),
            },
            duration_secs: 180,
            cover_url: format!("https://i0.hdslb.com/bfs/archive/{bvid}.jpg"),
            page_count: 1,
            part_title: None,
        }
    }

    fn test_headers() -> BiliHeaders {
        BiliHeaders {
            user_agent: "TestUA".into(),
            referer: "https://www.bilibili.com/".into(),
            accept_language: "zh-CN".into(),
            cookie: None,
        }
    }

    fn test_stream(url: impl Into<String>) -> ResolvedStream {
        ResolvedStream {
            url: url.into(),
            backup_urls: Vec::new(),
            quality: AudioQuality::K192,
            quality_code: 30280,
            size_bytes: Some(1024),
            headers: test_headers(),
        }
    }

    fn unique_temp_paths(label: &str) -> XdgPaths {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "bilitune-player-{label}-{}-{nanos}",
            std::process::id()
        ));
        XdgPaths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
        }
    }

    pub(super) struct MockEngine {
        loaded_urls: Mutex<Vec<String>>,
        play_calls: AtomicUsize,
        pause_calls: AtomicUsize,
        stop_calls: AtomicUsize,
        last_seek_ms: Mutex<Option<u64>>,
        last_volume: Mutex<Option<f64>>,
        position_ms: AtomicU64,
        duration_ms: Mutex<Option<u64>>,
        visualizer_active: AtomicBool,
        visualizer_history: Mutex<Vec<bool>>,
        fail_next_load: Mutex<Option<String>>,
        load_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
        vis_tx: watch::Sender<VisualizerFrame>,
    }

    impl MockEngine {
        pub(super) fn new() -> Self {
            let (vis_tx, _) = watch::channel(VisualizerFrame::default());
            Self {
                loaded_urls: Mutex::new(Vec::new()),
                play_calls: AtomicUsize::new(0),
                pause_calls: AtomicUsize::new(0),
                stop_calls: AtomicUsize::new(0),
                last_seek_ms: Mutex::new(None),
                last_volume: Mutex::new(None),
                position_ms: AtomicU64::new(0),
                duration_ms: Mutex::new(None),
                visualizer_active: AtomicBool::new(false),
                visualizer_history: Mutex::new(Vec::new()),
                fail_next_load: Mutex::new(None),
                load_gate: Mutex::new(None),
                vis_tx,
            }
        }
    }

    impl AudioEngine for MockEngine {
        fn load_and_play(&self, url: &str, _headers: &BiliHeaders) -> Result<()> {
            let gate = self.load_gate.lock().unwrap().take();
            if let Some((entered_tx, release_rx)) = gate {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            }
            if let Some(msg) = self.fail_next_load.lock().unwrap().take() {
                return Err(BiliError::Playback(msg));
            }
            self.loaded_urls.lock().unwrap().push(url.to_string());
            Ok(())
        }

        fn play(&self) -> Result<()> {
            self.play_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn pause(&self) -> Result<()> {
            self.pause_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn stop(&self) -> Result<()> {
            self.stop_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn seek(&self, position_ms: u64) -> Result<()> {
            *self.last_seek_ms.lock().unwrap() = Some(position_ms);
            self.position_ms.store(position_ms, Ordering::SeqCst);
            Ok(())
        }

        fn set_volume(&self, volume: f64) -> Result<()> {
            *self.last_volume.lock().unwrap() = Some(volume);
            Ok(())
        }

        fn position_ms(&self) -> u64 {
            self.position_ms.load(Ordering::SeqCst)
        }

        fn duration_ms(&self) -> Option<u64> {
            *self.duration_ms.lock().unwrap()
        }

        fn set_visualizer_active(&self, active: bool) {
            self.visualizer_active.store(active, Ordering::SeqCst);
            self.visualizer_history.lock().unwrap().push(active);
        }

        fn visualizer_rx(&self) -> watch::Receiver<VisualizerFrame> {
            self.vis_tx.subscribe()
        }
    }

    pub(super) struct MockResolver {
        calls: Mutex<Vec<(String, String, AudioQuality)>>,
        details_calls: Mutex<Vec<String>>,
        details_override: Mutex<Option<(Track, Vec<PageInfo>)>>,
        scripted: Mutex<VecDeque<Result<ResolvedStream>>>,
        search_results: Mutex<Vec<Track>>,
        related_calls: Mutex<Vec<String>>,
        related_queue: Mutex<VecDeque<Result<Vec<Track>>>>,
        gate_bvid: Option<(String, Arc<Notify>, Arc<Notify>)>,
    }

    impl MockResolver {
        pub(super) fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                details_calls: Mutex::new(Vec::new()),
                details_override: Mutex::new(None),
                scripted: Mutex::new(VecDeque::new()),
                search_results: Mutex::new(Vec::new()),
                related_calls: Mutex::new(Vec::new()),
                related_queue: Mutex::new(VecDeque::new()),
                gate_bvid: None,
            }
        }
    }

    #[async_trait]
    impl StreamResolver for MockResolver {
        async fn resolve_audio_stream(
            &self,
            bvid: &str,
            cid: &str,
            preferred: AudioQuality,
        ) -> Result<ResolvedStream> {
            let call_num = {
                let mut calls = self.calls.lock().unwrap();
                calls.push((bvid.to_string(), cid.to_string(), preferred));
                calls.len()
            };
            if let Some((ref gated, ref entered, ref release)) = self.gate_bvid {
                if gated == bvid {
                    entered.notify_one();
                    release.notified().await;
                }
            }
            if let Some(res) = self.scripted.lock().unwrap().pop_front() {
                res
            } else {
                Ok(test_stream(format!(
                    "https://cdn.example/{bvid}/{cid}/{call_num}.m4s"
                )))
            }
        }

        async fn search(&self, _keyword: &str, _page: u32) -> Result<Vec<Track>> {
            Ok(self.search_results.lock().unwrap().clone())
        }

        async fn video_details(&self, bvid: &str) -> Result<(Track, Vec<PageInfo>)> {
            self.details_calls.lock().unwrap().push(bvid.to_string());
            if let Some(custom) = self.details_override.lock().unwrap().clone() {
                return Ok(custom);
            }
            Ok((
                mock_track(bvid),
                vec![PageInfo {
                    page: 1,
                    cid: "1".into(),
                    part: "P1".into(),
                    duration_secs: 180,
                }],
            ))
        }

        async fn fetch_toplist(&self) -> Result<Vec<Track>> {
            Ok(self.search_results.lock().unwrap().clone())
        }

        async fn fetch_region_rcmd(&self, _page: u32, _count: u32) -> Result<Vec<Track>> {
            Ok(self.search_results.lock().unwrap().clone())
        }

        async fn fetch_related_tracks(&self, bvid: &str) -> Result<Vec<Track>> {
            self.related_calls.lock().unwrap().push(bvid.to_string());
            if let Some(res) = self.related_queue.lock().unwrap().pop_front() {
                res
            } else {
                Ok(Vec::new())
            }
        }

        async fn fetch_fav_folders(&self, uid: i64) -> Result<Vec<FavFolder>> {
            Ok(vec![FavFolder {
                id: 1,
                mid: uid,
                title: "Default Fav".into(),
                media_count: 1,
                is_season: false,
            }])
        }

        async fn fetch_fav_items(
            &self,
            _folder: &FavFolder,
            _page: u32,
            _page_size: u32,
        ) -> Result<(Vec<Track>, bool)> {
            Ok((self.search_results.lock().unwrap().clone(), false))
        }
    }

    pub(super) struct MockLyrics {
        by_bvid: Mutex<HashMap<String, Option<LyricsDocument>>>,
        gate_bvid: Option<(String, Arc<Notify>, Arc<Notify>)>,
    }

    impl MockLyrics {
        pub(super) fn new() -> Self {
            Self {
                by_bvid: Mutex::new(HashMap::new()),
                gate_bvid: None,
            }
        }
    }

    #[async_trait]
    impl LyricsProvider for MockLyrics {
        async fn get_lyrics(
            &self,
            track: &Track,
            offset_ms: i64,
        ) -> Result<Option<LyricsDocument>> {
            if let Some((ref gated, ref entered, ref release)) = self.gate_bvid {
                if gated == &track.id.bvid {
                    entered.notify_one();
                    release.notified().await;
                }
            }
            let doc = self
                .by_bvid
                .lock()
                .unwrap()
                .get(&track.id.bvid)
                .cloned()
                .flatten()
                .map(|mut d| {
                    d.offset_ms = offset_ms;
                    d
                });
            Ok(doc)
        }
    }

    pub(super) struct MockSmsAuth {
        submit_result: Mutex<Option<Result<AuthStatus>>>,
    }

    impl MockSmsAuth {
        pub(super) fn new() -> Self {
            Self {
                submit_result: Mutex::new(None),
            }
        }
    }

    #[async_trait]
    impl SmsAuthProvider for MockSmsAuth {
        async fn send_sms_code(&self, _country_cid: &str, _phone: &str) -> Result<String> {
            Ok("mock-captcha-key".into())
        }

        async fn submit_sms(
            &self,
            _country_cid: &str,
            _phone: &str,
            _code: &str,
            _captcha_key: &str,
        ) -> Result<AuthStatus> {
            self.submit_result
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| Ok(AuthStatus::default()))
        }
    }

    pub(super) struct MockCovers {
        gate_url_substr: Option<(String, Arc<Notify>, Arc<Notify>)>,
    }

    impl MockCovers {
        pub(super) fn new() -> Self {
            Self {
                gate_url_substr: None,
            }
        }
    }

    #[async_trait]
    impl CoverStore for MockCovers {
        async fn ensure_cached(&self, url: &str) -> Result<PathBuf> {
            if let Some((ref needle, ref entered, ref release)) = self.gate_url_substr {
                if url.contains(needle) {
                    entered.notify_one();
                    release.notified().await;
                }
            }
            let name = url.rsplit('/').next().unwrap_or("cover.jpg");
            Ok(PathBuf::from(format!("/tmp/mock-covers/{name}")))
        }
    }

    pub(super) struct MockAuth {
        poll_status: Mutex<QrPollStatus>,
        restored: Mutex<AuthStatus>,
        logout_calls: AtomicUsize,
    }

    impl MockAuth {
        pub(super) fn new() -> Self {
            Self {
                poll_status: Mutex::new(QrPollStatus::Waiting),
                restored: Mutex::new(AuthStatus::default()),
                logout_calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl AuthService for MockAuth {
        async fn generate(&self) -> Result<QrLoginInfo> {
            Ok(QrLoginInfo {
                url: "https://passport.bilibili.com/qr".into(),
                qrcode_key: "mock-key".into(),
            })
        }

        async fn poll(&self, _qrcode_key: &str) -> Result<QrPollStatus> {
            Ok(*self.poll_status.lock().unwrap())
        }

        async fn restore_session(&self) -> Result<AuthStatus> {
            Ok(self.restored.lock().unwrap().clone())
        }

        async fn logout(&self) -> Result<()> {
            self.logout_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn build_harness(
        resolver: Arc<MockResolver>,
        covers: Arc<MockCovers>,
        auth: Arc<MockAuth>,
        paths: XdgPaths,
    ) -> (PlayerService, Arc<MockEngine>) {
        build_harness_with_store(
            resolver,
            covers,
            auth,
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(
                LibraryStore::open_in_memory().expect("in-memory LibraryStore"),
            )),
            paths,
        )
    }

    fn build_harness_with_store(
        resolver: Arc<MockResolver>,
        covers: Arc<MockCovers>,
        auth: Arc<MockAuth>,
        sms_auth: Arc<MockSmsAuth>,
        lyrics: Arc<MockLyrics>,
        store: Arc<Mutex<LibraryStore>>,
        paths: XdgPaths,
    ) -> (PlayerService, Arc<MockEngine>) {
        let engine = Arc::new(MockEngine::new());
        let mut svc = PlayerService::new_with_providers(
            resolver,
            covers,
            auth,
            sms_auth,
            lyrics,
            store,
            Arc::clone(&engine) as Arc<dyn AudioEngine>,
            paths,
            AppConfig::default(),
        );
        svc.set_retry_backoffs([Duration::from_millis(10), Duration::from_millis(20)]);
        (svc, engine)
    }

    async fn wait_until<F>(mut pred: F, msg: &str)
    where
        F: FnMut() -> bool,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if pred() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(pred(), "timed out waiting for: {msg}");
    }

    #[tokio::test]
    async fn play_mode_loop_one_and_loop_all_advance_correctly() {
        let mut svc = PlayerService::new_with_mock_engine();
        svc.set_queue(vec![mock_track("BV1"), mock_track("BV2")]);
        svc.set_play_mode(PlayMode::LoopOne);
        assert_eq!(svc.next_index_on_eos(), Some(0));
        svc.set_play_mode(PlayMode::LoopAll);
        svc.set_current_index(1);
        assert_eq!(svc.next_index_on_eos(), Some(0));
    }

    #[test]
    fn stale_play_generation_result_is_ignored_after_rapid_skip() {
        let mut svc = PlayerService::new_with_mock_engine();
        let gen1 = svc.next_generation();
        let gen2 = svc.next_generation();
        assert!(!svc.is_current_generation(gen1));
        assert!(svc.is_current_generation(gen2));
    }

    #[test]
    fn register_single_tui_evicts_previous_non_multi_client() {
        let mut reg = ClientRegistry::default();
        assert_eq!(reg.register(":1.100", false), None);
        assert_eq!(reg.register(":1.200", false), Some(":1.100".to_string()));
        assert_eq!(reg.register(":1.300", true), None);
    }

    #[test]
    fn play_mode_sequential_and_shuffle_advance_correctly() {
        let mut svc = PlayerService::new_with_mock_engine();
        assert_eq!(svc.next_index_on_eos(), None);

        svc.set_queue(vec![mock_track("BV1"), mock_track("BV2"), mock_track("BV3")]);
        svc.set_play_mode(PlayMode::Sequential);
        assert_eq!(svc.next_index_on_eos(), Some(1));
        svc.set_current_index(2);
        assert_eq!(svc.next_index_on_eos(), None);

        svc.set_play_mode(PlayMode::Shuffle);
        for _ in 0..32 {
            let next = svc.next_index_on_eos().expect("shuffle returns index");
            assert_ne!(next, 2, "shuffle must not immediately repeat current index");
            assert!(next < 3);
        }

        // A single-track queue stops at EOS in Sequential / LoopAll / Shuffle,
        // and only repeats when explicitly set to LoopOne.
        svc.set_queue(vec![mock_track("BV_ONLY")]);
        assert_eq!(svc.next_index_on_eos(), None);
        svc.set_play_mode(PlayMode::LoopAll);
        assert_eq!(svc.next_index_on_eos(), None);
        svc.set_play_mode(PlayMode::LoopOne);
        assert_eq!(svc.next_index_on_eos(), Some(0));
    }

    #[test]
    fn client_registry_visualizer_gating_and_eviction() {
        let resolver = Arc::new(MockResolver::new());
        let covers = Arc::new(MockCovers::new());
        let auth = Arc::new(MockAuth::new());
        let (mut svc, engine) = build_harness(resolver, covers, auth, unique_temp_paths("vis"));
        let mut events = svc.subscribe_events();

        assert_eq!(svc.register_client(":1.10", false), None);
        assert_eq!(svc.register_client(":1.10", false), None);
        assert_eq!(svc.set_client_visualizer(":1.999", true), None);

        assert_eq!(svc.set_client_visualizer(":1.10", true), Some(true));
        assert!(engine.visualizer_active.load(Ordering::SeqCst));

        assert_eq!(svc.register_client(":1.20", true), None);
        assert_eq!(svc.set_client_visualizer(":1.20", true), None);
        assert!(engine.visualizer_active.load(Ordering::SeqCst));

        assert_eq!(svc.register_client(":1.30", false), Some(":1.10".into()));
        assert_eq!(
            events.try_recv().unwrap(),
            DaemonEvent::SessionReplaced {
                target_bus_name: ":1.10".into()
            }
        );
        assert!(engine.visualizer_active.load(Ordering::SeqCst));

        assert!(!svc.unregister_client(":1.10"));
        assert!(svc.unregister_client(":1.20"));
        assert!(!engine.visualizer_active.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn rapid_skip_discards_stale_stream_and_cover_resolution() {
        let stream_entered = Arc::new(Notify::new());
        let stream_release = Arc::new(Notify::new());
        let cover_entered = Arc::new(Notify::new());
        let cover_release = Arc::new(Notify::new());

        let mut resolver = MockResolver::new();
        resolver.gate_bvid = Some((
            "BV1".into(),
            Arc::clone(&stream_entered),
            Arc::clone(&stream_release),
        ));
        let resolver = Arc::new(resolver);

        let mut covers = MockCovers::new();
        covers.gate_url_substr = Some((
            "BV1".into(),
            Arc::clone(&cover_entered),
            Arc::clone(&cover_release),
        ));
        let covers = Arc::new(covers);

        let (mut svc, engine) = build_harness(
            resolver,
            covers,
            Arc::new(MockAuth::new()),
            unique_temp_paths("skip"),
        );
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track("BV1"), mock_track("BV2")]);

        svc.play_at(0).await.unwrap();
        stream_entered.notified().await;
        cover_entered.notified().await;

        svc.play_at(1).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "BV2 loaded",
        )
        .await;
        wait_until(
            || svc.current_cover_path().is_some(),
            "BV2 cover cached",
        )
        .await;

        stream_release.notify_one();
        cover_release.notify_one();
        tokio::time::sleep(Duration::from_millis(30)).await;

        let loaded = engine.loaded_urls.lock().unwrap().clone();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].contains("/BV2/"));
        assert!(
            svc.current_cover_path()
                .unwrap()
                .to_string_lossy()
                .contains("BV2")
        );

        while let Ok(ev) = events.try_recv() {
            if let DaemonEvent::MetadataChanged {
                cover_path: Some(path),
                ..
            } = ev
            {
                assert!(
                    path.to_string_lossy().contains("BV2"),
                    "stale BV1 cover leaked: {path:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn on_demand_stream_resolution_resolves_fresh_url_each_play() {
        let resolver = Arc::new(MockResolver::new());
        let (mut svc, engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("fresh"),
        );
        svc.set_queue(vec![mock_track("BV1")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "first load",
        )
        .await;

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 2,
            "second load",
        )
        .await;

        let loaded = engine.loaded_urls.lock().unwrap().clone();
        assert_ne!(loaded[0], loaded[1]);
        assert_eq!(resolver.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn recovery_retries_twice_then_enters_error_and_emits_event() {
        let resolver = Arc::new(MockResolver::new());
        {
            let mut scripted = resolver.scripted.lock().unwrap();
            scripted.push_back(Err(BiliError::Network("timeout 1".into())));
            scripted.push_back(Err(BiliError::Upstream("502".into())));
            scripted.push_back(Err(BiliError::Network("timeout 3".into())));
        }
        let (mut svc, _engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("retry-cap"),
        );
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track("BV1")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || svc.state().status == PlaybackStatus::Error,
            "terminal Error state after 2 retries",
        )
        .await;

        assert_eq!(resolver.calls.lock().unwrap().len(), 3);
        let mut saw_recovering = false;
        let mut saw_error_event = false;
        while let Ok(ev) = events.try_recv() {
            match ev {
                DaemonEvent::StateChanged(st) if st.status == PlaybackStatus::Recovering => {
                    saw_recovering = true;
                }
                DaemonEvent::ErrorOccurred { category, .. } if category == "network" => {
                    saw_error_event = true;
                }
                _ => {}
            }
        }
        assert!(saw_recovering);
        assert!(saw_error_event);
    }

    #[tokio::test]
    async fn recovery_ignores_duplicate_errors_while_in_flight_and_succeeds_on_retry() {
        let resolver = Arc::new(MockResolver::new());
        let (mut svc, engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("dup-err"),
        );
        svc.set_queue(vec![mock_track("BV1")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "initial load",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        svc.handle_audio_event(AudioEvent::Error("reset 1".into()))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Recovering);
        svc.handle_audio_event(AudioEvent::Error("reset dup".into()))
            .await;

        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 2,
            "recovery reload",
        )
        .await;
        assert_eq!(resolver.calls.lock().unwrap().len(), 2);

        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Playing);
    }

    #[tokio::test]
    async fn charge_only_preview_and_risk_control_skip_recovery_retries() {
        let resolver = Arc::new(MockResolver::new());
        resolver
            .scripted
            .lock()
            .unwrap()
            .push_back(Err(BiliError::ChargeOnlyPreview("vip only".into())));
        let (mut svc, engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("no-retry"),
        );
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track("BV1"), mock_track("BV2")]);

        // Charge-only preview skips recovery retries on BV1 and auto-skips to BV2.
        svc.play_at(0).await.unwrap();
        wait_until(
            || {
                svc.current_index() == Some(1)
                    && engine
                        .loaded_urls
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|u| u.contains("/BV2/"))
            },
            "auto-skip to BV2 after charge-only error on BV1",
        )
        .await;
        // Exactly 2 calls: 1 failed call for BV1 (no retries) + 1 successful call for BV2.
        assert_eq!(resolver.calls.lock().unwrap().len(), 2);

        let mut categories = Vec::new();
        while let Ok(ev) = events.try_recv() {
            if let DaemonEvent::ErrorOccurred { category, .. } = ev {
                categories.push(category);
            }
        }
        assert_eq!(categories, vec!["charge_only"]);

        // Risk control skips recovery retries AND does not auto-skip to avoid hammering the API.
        resolver
            .scripted
            .lock()
            .unwrap()
            .push_back(Err(BiliError::RiskControl("412".into())));
        svc.play_at(0).await.unwrap();
        wait_until(
            || {
                svc.state().status == PlaybackStatus::Error
                    && resolver.calls.lock().unwrap().len() == 3
            },
            "immediate Error for risk control",
        )
        .await;
    }

    #[tokio::test]
    async fn queue_crud_updates_current_index_and_stops_when_removing_active_track() {
        let (mut svc, engine) = build_harness(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("queue"),
        );

        assert_eq!(svc.enqueue(mock_track_with_cid("BV1", "10")), 0);
        assert_eq!(svc.enqueue(mock_track_with_cid("BV1", "20")), 1);
        assert_eq!(svc.enqueue(mock_track_with_cid("BV2", "30")), 2);

        svc.play_track(mock_track_with_cid("BV1", "20"))
            .await
            .unwrap();
        assert_eq!(svc.queue().len(), 3);
        assert_eq!(svc.current_index(), Some(1));

        svc.move_queue_item(2, 0).unwrap();
        assert_eq!(svc.queue()[0].id.bvid, "BV2");
        assert_eq!(svc.current_index(), Some(2));

        let removed = svc.remove_from_queue(0).unwrap();
        assert_eq!(removed.id.bvid, "BV2");
        assert_eq!(svc.current_index(), Some(1));

        let stops_before = engine.stop_calls.load(Ordering::SeqCst);
        let removed_active = svc.remove_from_queue(1).unwrap();
        assert_eq!(removed_active.id.cid, "20");
        assert!(engine.stop_calls.load(Ordering::SeqCst) > stops_before);
        assert_eq!(svc.state().status, PlaybackStatus::Idle);
        assert_eq!(svc.current_index(), Some(0));

        svc.clear_queue();
        assert!(svc.queue().is_empty());
        assert_eq!(svc.current_index(), None);
        assert_eq!(svc.state().current_track, None);
    }

    #[tokio::test]
    async fn audio_events_drive_eight_playback_states_and_suppress_transition_glitches() {
        let (mut svc, engine) = build_harness(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("states"),
        );
        assert_eq!(svc.state().status, PlaybackStatus::Idle);

        svc.set_queue(vec![mock_track("BV1"), mock_track("BV2")]);
        svc.play_at(0).await.unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Loading);
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "BV1 loaded",
        )
        .await;

        // Internal stop() Idle and preroll Paused during Loading must be ignored.
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Idle))
            .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Paused))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Loading);

        svc.handle_audio_event(AudioEvent::DurationChanged(200_000))
            .await;
        assert_eq!(svc.state().duration_ms, 200_000);

        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Playing);

        svc.handle_audio_event(AudioEvent::Buffering(40)).await;
        assert_eq!(svc.state().status, PlaybackStatus::Buffering);
        svc.handle_audio_event(AudioEvent::Buffering(100)).await;
        assert_eq!(svc.state().status, PlaybackStatus::Playing);

        svc.pause().unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Paused);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Paused);
        svc.play().await.unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Playing);

        svc.handle_audio_event(AudioEvent::EndOfStream).await;
        assert_eq!(svc.current_index(), Some(1));
        wait_until(
            || {
                engine
                    .loaded_urls
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|u| u.contains("/BV2/"))
            },
            "EOS advances to BV2",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        svc.handle_audio_event(AudioEvent::EndOfStream).await;
        assert_eq!(svc.state().status, PlaybackStatus::Ended);
        assert_eq!(svc.state().position_ms, 180_000);
    }

    #[tokio::test]
    async fn pause_during_loading_cancels_autoplay_and_seek_volume_clamp() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut resolver = MockResolver::new();
        resolver.gate_bvid = Some(("BV1".into(), Arc::clone(&entered), Arc::clone(&release)));
        let resolver = Arc::new(resolver);

        let (mut svc, engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("transport"),
        );
        svc.set_queue(vec![mock_track("BV1")]);

        svc.play_at(0).await.unwrap();
        entered.notified().await;
        svc.pause().unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Paused);

        release.notify_one();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(engine.loaded_urls.lock().unwrap().is_empty());

        svc.set_volume(2.5).unwrap();
        assert_eq!(svc.state().volume, 1.5);
        assert_eq!(*engine.last_volume.lock().unwrap(), Some(1.5));
        svc.set_volume(f64::NAN).unwrap();
        assert_eq!(svc.state().volume, 0.0);
        assert!(svc.state().muted);

        svc.seek(999_999).unwrap();
        assert_eq!(*engine.last_seek_ms.lock().unwrap(), Some(180_000));

        svc.stop().unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Idle);
        assert_eq!(svc.state().position_ms, 0);
    }

    #[tokio::test]
    async fn update_config_persists_atomically_and_facade_clamps_search_page_size() {
        let paths = unique_temp_paths("config");
        let resolver = Arc::new(MockResolver::new());
        *resolver.search_results.lock().unwrap() = (0..60)
            .map(|i| mock_track(&format!("BV{i}")))
            .collect();
        let auth = Arc::new(MockAuth::new());

        let (mut svc, _engine) = build_harness(
            resolver,
            Arc::new(MockCovers::new()),
            Arc::clone(&auth),
            paths.clone(),
        );
        let mut events = svc.subscribe_events();

        let mut cfg = svc.config().clone();
        cfg.preferred_quality = AudioQuality::HiRes;
        cfg.visualizer_fps = 60;
        svc.update_config(cfg.clone()).unwrap();
        assert_eq!(AppConfig::load_or_default(&paths).unwrap(), cfg);

        let leftovers: Vec<_> = fs::read_dir(&paths.config_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("tmp"))
            .collect();
        assert!(leftovers.is_empty());

        assert_eq!(svc.search("test", 1, 0).await.unwrap().len(), 1);
        assert_eq!(svc.search("test", 1, 999).await.unwrap().len(), 50);

        *auth.poll_status.lock().unwrap() = QrPollStatus::Success;
        *auth.restored.lock().unwrap() = AuthStatus {
            logged_in: true,
            uid: Some("12345".into()),
            username: Some("Tester".into()),
            avatar_url: None,
            degraded_reason: None,
        };
        assert_eq!(svc.poll_qr_login("k").await.unwrap(), QrPollStatus::Success);
        assert!(svc.auth_status().logged_in);
        assert_eq!(
            events.try_recv().unwrap(),
            DaemonEvent::LoginStateChanged(svc.auth_status())
        );

        svc.logout().await.unwrap();
        assert!(!svc.auth_status().logged_in);
        assert_eq!(auth.logout_calls.load(Ordering::SeqCst), 1);

        let _ = fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[tokio::test]
    async fn stale_audio_error_during_loading_does_not_spawn_recovery_or_consume_retries() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut resolver = MockResolver::new();
        resolver.gate_bvid = Some(("BV1".into(), Arc::clone(&entered), Arc::clone(&release)));
        let resolver = Arc::new(resolver);

        let (mut svc, engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("stale-err-loading"),
        );
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track("BV1")]);

        svc.play_at(0).await.unwrap();
        entered.notified().await;

        // `loaded_generation` is still None while BV1 resolves; stale bus events must be ignored.
        svc.handle_audio_event(AudioEvent::Error("stale error".into()))
            .await;
        svc.handle_audio_event(AudioEvent::EndOfStream).await;
        svc.handle_audio_event(AudioEvent::DurationChanged(99_000))
            .await;
        svc.handle_audio_event(AudioEvent::Buffering(10)).await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Loading);
        assert_eq!(svc.state().duration_ms, 180_000);

        while let Ok(ev) = events.try_recv() {
            assert!(!matches!(
                ev,
                DaemonEvent::ErrorOccurred { .. }
                    | DaemonEvent::StateChanged(PlaybackState {
                        status: PlaybackStatus::Recovering | PlaybackStatus::Playing,
                        ..
                    })
            ));
        }

        release.notify_one();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "BV1 initial load",
        )
        .await;
        assert_eq!(resolver.calls.lock().unwrap().len(), 1);

        // Full 2-retry budget remains intact after the stale Loading error was ignored.
        {
            let mut scripted = resolver.scripted.lock().unwrap();
            scripted.push_back(Err(BiliError::Network("retry 1".into())));
            scripted.push_back(Err(BiliError::Network("retry 2".into())));
        }
        svc.handle_audio_event(AudioEvent::Error("real error".into()))
            .await;
        entered.notified().await;
        release.notify_one();
        entered.notified().await;
        release.notify_one();
        wait_until(
            || svc.state().status == PlaybackStatus::Error,
            "Error after exhausting 2 retries",
        )
        .await;
        assert_eq!(resolver.calls.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn stale_playing_event_is_ignored_after_pause_stop_and_clear_queue() {
        let (mut svc, engine) = build_harness(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("stale-playing"),
        );
        svc.set_queue(vec![mock_track("BV1")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "BV1 loaded",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Playing);

        svc.pause().unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Paused);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Paused);

        svc.play().await.unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Playing);
        svc.stop().unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Idle);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Idle);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 2,
            "BV1 reloaded",
        )
        .await;
        svc.clear_queue();
        assert_eq!(svc.state().status, PlaybackStatus::Idle);
        assert_eq!(svc.state().current_track, None);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Idle);
    }

    #[tokio::test]
    async fn loading_audio_event_does_not_clobber_recovering_or_paused() {
        let (mut svc, engine) = build_harness(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("loading-suppress"),
        );
        svc.set_queue(vec![mock_track("BV1")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "BV1 loaded",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        svc.pause().unwrap();
        assert_eq!(svc.state().status, PlaybackStatus::Paused);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Loading))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Paused);

        svc.play().await.unwrap();
        svc.handle_audio_event(AudioEvent::Error("transient".into()))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Recovering);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Loading))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Recovering);
    }

    #[tokio::test]
    async fn concurrent_audio_error_during_failing_load_does_not_double_burn_retry_budget() {
        let resolver = Arc::new(MockResolver::new());
        let (mut svc, engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("concurrent-load-err"),
        );
        let mut events = svc.subscribe_events();
        let track = mock_track("BV1");
        svc.set_queue(vec![track.clone()]);

        let generation = svc.next_generation();
        {
            let mut st = lock_unpoisoned(&svc.shared);
            st.desired_playing = true;
            st.playback.status = PlaybackStatus::Loading;
            st.playback.current_index = Some(0);
            st.playback.current_track = Some(track.clone());
            st.playback.duration_ms = track.duration_secs.saturating_mul(1000);
        }

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *engine.fail_next_load.lock().unwrap() = Some("load failed".into());
        *engine.load_gate.lock().unwrap() = Some((entered_tx, release_rx));

        let ctx = svc.task_context();
        let load_thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(run_load_and_recover(ctx, generation, track, None));
        });

        wait_until(
            || entered_rx.try_recv().is_ok(),
            "run_load_and_recover entered engine.load_and_play",
        )
        .await;

        // While load_and_play is blocked about to return Err, a concurrent bus Error takes over recovery.
        svc.handle_audio_event(AudioEvent::Error("concurrent bus error".into()))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Recovering);
        assert_eq!(lock_unpoisoned(&svc.shared).recovery_attempts, 1);

        let _ = release_tx.send(());
        load_thread.join().unwrap();

        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "single recovery task reloads BV1",
        )
        .await;
        assert_eq!(resolver.calls.lock().unwrap().len(), 2);
        assert_eq!(lock_unpoisoned(&svc.shared).recovery_attempts, 1);

        // Wait briefly to confirm no duplicate recovery loop ran.
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(resolver.calls.lock().unwrap().len(), 2);
        assert_eq!(engine.loaded_urls.lock().unwrap().len(), 1);
        while let Ok(ev) = events.try_recv() {
            assert!(!matches!(ev, DaemonEvent::ErrorOccurred { .. }));
        }

        // One more recovery attempt remains before entering terminal Error.
        resolver
            .scripted
            .lock()
            .unwrap()
            .push_back(Err(BiliError::Network("final retry fails".into())));
        svc.handle_audio_event(AudioEvent::Error("second bus error".into()))
            .await;
        wait_until(
            || svc.state().status == PlaybackStatus::Error,
            "Error after second (final) retry",
        )
        .await;
        assert_eq!(resolver.calls.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn play_track_with_empty_cid_resolves_canonical_cid_and_updates_queue_and_metadata() {
        let resolver = Arc::new(MockResolver::new());
        *resolver.details_override.lock().unwrap() = Some((
            mock_track_with_cid("BV1search", "555666"),
            vec![PageInfo {
                page: 1,
                cid: "555666".into(),
                part: "Main".into(),
                duration_secs: 240,
            }],
        ));
        let (mut svc, engine) = build_harness(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            unique_temp_paths("empty-cid"),
        );
        let mut events = svc.subscribe_events();

        let mut search_track = mock_track_with_cid("BV1search", "");
        search_track.duration_secs = 0;
        svc.play_track(search_track).await.unwrap();

        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "search track loaded with resolved cid",
        )
        .await;

        assert_eq!(resolver.details_calls.lock().unwrap().as_slice(), &["BV1search"]);
        assert_eq!(resolver.calls.lock().unwrap()[0].1, "555666");
        assert_eq!(svc.queue()[0].id.cid, "555666");
        assert_eq!(svc.queue()[0].duration_secs, 240);
        assert_eq!(
            svc.state().current_track.as_ref().unwrap().id.cid,
            "555666"
        );
        assert_eq!(svc.state().duration_ms, 240_000);
        assert!(engine.loaded_urls.lock().unwrap()[0].contains("/BV1search/555666/"));

        let mut saw_canonical_queue = false;
        let mut saw_canonical_meta = false;
        while let Ok(ev) = events.try_recv() {
            match ev {
                DaemonEvent::QueueChanged { items, .. }
                    if items.first().is_some_and(|t| t.id.cid == "555666") =>
                {
                    saw_canonical_queue = true;
                }
                DaemonEvent::MetadataChanged {
                    track: Some(track), ..
                } if track.id.cid == "555666" => {
                    saw_canonical_meta = true;
                }
                _ => {}
            }
        }
        assert!(saw_canonical_queue, "expected QueueChanged with canonical cid");
        assert!(
            saw_canonical_meta,
            "expected MetadataChanged with canonical cid"
        );
    }

    #[tokio::test]
    async fn stale_auth_status_with_older_epoch_is_discarded_after_login_or_logout() {
        let mut svc = PlayerService::new_with_mock_engine();
        let mut events = svc.subscribe_events();

        let startup_epoch = svc.auth_epoch();
        let login_epoch = svc.bump_auth_epoch();
        assert!(login_epoch > startup_epoch);

        let logged_in = AuthStatus {
            logged_in: true,
            uid: Some("42".into()),
            username: Some("FreshUser".into()),
            avatar_url: None,
            degraded_reason: None,
        };
        assert!(svc.set_auth_status_if_epoch(login_epoch, logged_in.clone()));
        assert_eq!(svc.auth_status(), logged_in);
        assert_eq!(
            events.try_recv().unwrap(),
            DaemonEvent::LoginStateChanged(logged_in.clone())
        );

        // Stale startup restore finishing late with logged-out status must be ignored.
        assert!(!svc.set_auth_status_if_epoch(startup_epoch, AuthStatus::default()));
        assert_eq!(svc.auth_status(), logged_in);
        assert!(events.try_recv().is_err());

        // Logout bumps epoch again; stale login status from login_epoch must be ignored.
        let logout_epoch = svc.bump_auth_epoch();
        assert!(logout_epoch > login_epoch);
        svc.set_auth_status(AuthStatus::default());
        assert!(!svc.set_auth_status_if_epoch(login_epoch, logged_in));
        assert!(!svc.auth_status().logged_in);
    }

    #[tokio::test]
    async fn startup_restores_persisted_queue_snapshot_without_autoplaying() {
        let paths = unique_temp_paths("restore-queue");
        let db_path = paths.data_dir.join("bilitune.db");
        let store = Arc::new(Mutex::new(LibraryStore::open(&db_path).unwrap()));
        let t1 = mock_track_with_cid("BV1r1", "11");
        let t2 = mock_track_with_cid("BV1r2", "22");
        store
            .lock()
            .unwrap()
            .save_queue_snapshot(&QueueSnapshot {
                items: vec![t1.clone(), t2.clone()],
                current_index: Some(1),
                position_ms: 45_000,
                play_mode: PlayMode::LoopAll,
            })
            .unwrap();
        drop(store);

        let reopened = Arc::new(Mutex::new(LibraryStore::open(&db_path).unwrap()));
        let engine = Arc::new(MockEngine::new());
        let svc = PlayerService::new_with_providers(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            reopened,
            Arc::clone(&engine) as Arc<dyn AudioEngine>,
            paths.clone(),
            AppConfig::default(),
        );

        assert_eq!(svc.queue(), vec![t1, t2.clone()]);
        assert_eq!(svc.current_index(), Some(1));
        assert_eq!(svc.state().current_track, Some(t2));
        assert_eq!(svc.state().position_ms, 45_000);
        assert_eq!(svc.state().play_mode, PlayMode::LoopAll);
        assert!(matches!(
            svc.state().status,
            PlaybackStatus::Idle | PlaybackStatus::Paused
        ));
        assert!(engine.loaded_urls.lock().unwrap().is_empty());

        let _ = fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[tokio::test]
    async fn play_records_history_and_queue_mutations_persist_snapshot() {
        let paths = unique_temp_paths("history-snapshot");
        let db_path = paths.data_dir.join("bilitune.db");
        let store = Arc::new(Mutex::new(LibraryStore::open(&db_path).unwrap()));
        let (mut svc, engine) = build_harness_with_store(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::clone(&store),
            paths.clone(),
        );

        let t1 = mock_track_with_cid("BV1h1", "10");
        let t2 = mock_track_with_cid("BV1h2", "20");
        svc.enqueue(t1.clone());
        svc.play_track(t2.clone()).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "BV1h2 loaded",
        )
        .await;

        assert_eq!(svc.get_history(10).unwrap(), vec![t2.clone()]);

        svc.move_queue_item(1, 0).unwrap();
        svc.set_play_mode(PlayMode::Shuffle);
        let snap = store.lock().unwrap().load_queue_snapshot().unwrap().unwrap();
        assert_eq!(snap.items, vec![t2.clone(), t1.clone()]);
        assert_eq!(snap.current_index, Some(0));
        assert_eq!(snap.play_mode, PlayMode::Shuffle);

        svc.remove_from_queue(1).unwrap();
        let snap = store.lock().unwrap().load_queue_snapshot().unwrap().unwrap();
        assert_eq!(snap.items, vec![t2]);

        svc.clear_queue();
        let snap = store.lock().unwrap().load_queue_snapshot().unwrap().unwrap();
        assert!(snap.items.is_empty());
        assert_eq!(snap.current_index, None);

        let _ = fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[tokio::test]
    async fn roaming_start_and_eos_auto_append_dedup_and_end_cleanly() {
        let resolver = Arc::new(MockResolver::new());
        let seed = mock_track_with_cid("BV1seed", "1");
        let r1 = mock_track_with_cid("BV1r1", "2");
        let r2 = mock_track_with_cid("BV1r2", "3");
        resolver.related_queue.lock().unwrap().push_back(Ok(vec![
            seed.clone(),
            r1.clone(),
            r1.clone(),
        ]));
        resolver
            .related_queue
            .lock()
            .unwrap()
            .push_back(Ok(vec![seed.clone(), r1.clone(), r2.clone()]));
        resolver
            .related_queue
            .lock()
            .unwrap()
            .push_back(Ok(vec![seed.clone(), r1.clone(), r2.clone()]));

        let (mut svc, engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("roam"),
        );

        let added = svc.start_roam("BV1seed").await.unwrap();
        assert_eq!(added, vec![r1.clone()]);
        assert_eq!(svc.queue(), vec![r1.clone()]);
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "roam starts playing r1",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        // EOS at end of queue fetches related tracks, dedups seed & r1, appends r2 and plays it.
        svc.handle_audio_event(AudioEvent::EndOfStream).await;
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 2,
            "EOS roam appends and loads r2",
        )
        .await;
        assert_eq!(svc.queue(), vec![r1, r2.clone()]);
        assert_eq!(svc.current_index(), Some(1));
        assert_eq!(svc.get_history(10).unwrap()[0], r2);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        // When no unseen tracks remain, EOS transitions cleanly to Ended without looping.
        svc.handle_audio_event(AudioEvent::EndOfStream).await;
        wait_until(
            || svc.state().status == PlaybackStatus::Ended,
            "EOS enters Ended when roam yields no new tracks",
        )
        .await;
        assert_eq!(resolver.related_calls.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn roaming_eos_api_failure_enters_ended_cleanly() {
        let resolver = Arc::new(MockResolver::new());
        let seed = mock_track_with_cid("BV1seed", "1");
        let r1 = mock_track_with_cid("BV1r1", "2");
        resolver
            .related_queue
            .lock()
            .unwrap()
            .push_back(Ok(vec![r1.clone()]));
        resolver
            .related_queue
            .lock()
            .unwrap()
            .push_back(Err(BiliError::Network("down".into())));

        let (mut svc, engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("roam-err"),
        );

        let _ = svc.start_roam(&seed.id.bvid).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "r1 loaded",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        svc.handle_audio_event(AudioEvent::EndOfStream).await;
        wait_until(
            || svc.state().status == PlaybackStatus::Ended,
            "EOS enters Ended on roam error",
        )
        .await;
    }

    #[test]
    fn like_and_playlist_crud_emit_playlist_changed_events() {
        let svc = PlayerService::new_with_mock_engine();
        let mut events = svc.subscribe_events();
        let t1 = mock_track_with_cid("BV1p1", "1");

        let pl = svc.create_playlist("Night").unwrap();
        assert_eq!(events.try_recv().unwrap(), DaemonEvent::PlaylistChanged);
        assert_eq!(svc.list_playlists().unwrap().len(), 2);

        assert!(svc.add_to_playlist(pl.id, &t1).unwrap());
        assert_eq!(events.try_recv().unwrap(), DaemonEvent::PlaylistChanged);
        assert!(!svc.add_to_playlist(pl.id, &t1).unwrap());
        assert!(events.try_recv().is_err());
        assert_eq!(svc.playlist_tracks(pl.id).unwrap(), vec![t1.clone()]);

        assert!(svc.toggle_like(&t1).unwrap());
        assert_eq!(events.try_recv().unwrap(), DaemonEvent::PlaylistChanged);
        assert!(svc.is_liked("BV1p1", "1").unwrap());

        assert!(svc.remove_from_playlist(pl.id, "BV1p1", "1").unwrap());
        assert_eq!(events.try_recv().unwrap(), DaemonEvent::PlaylistChanged);
        assert!(svc.playlist_tracks(pl.id).unwrap().is_empty());

        svc.delete_playlist(pl.id).unwrap();
        assert_eq!(events.try_recv().unwrap(), DaemonEvent::PlaylistChanged);
        assert_eq!(svc.list_playlists().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn lyrics_prefetch_guards_generation_and_set_lyric_offset_persists() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut lyrics = MockLyrics::new();
        lyrics.gate_bvid = Some(("BV1old".into(), Arc::clone(&entered), Arc::clone(&release)));
        let lyrics = Arc::new(lyrics);
        let doc_old = LyricsDocument {
            source: "netease".into(),
            lines: vec![bilitune_core::models::LyricLine {
                time_ms: 1000,
                text: "Old".into(),
                translation: None,
                words: Vec::new(),
            }],
            offset_ms: 0,
        };
        let doc_new = LyricsDocument {
            source: "lrclib".into(),
            lines: vec![bilitune_core::models::LyricLine {
                time_ms: 2000,
                text: "New".into(),
                translation: Some("新".into()),
                words: Vec::new(),
            }],
            offset_ms: 0,
        };
        lyrics
            .by_bvid
            .lock()
            .unwrap()
            .insert("BV1old".into(), Some(doc_old));
        lyrics
            .by_bvid
            .lock()
            .unwrap()
            .insert("BV1new".into(), Some(doc_new.clone()));

        let store = Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap()));
        store.lock().unwrap().set_lyric_offset("BV1new", "1", 350).unwrap();

        let (mut svc, _engine) = build_harness_with_store(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::clone(&lyrics),
            Arc::clone(&store),
            unique_temp_paths("lyrics"),
        );
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track("BV1old"), mock_track("BV1new")]);

        svc.play_at(0).await.unwrap();
        entered.notified().await;

        svc.play_at(1).await.unwrap();
        wait_until(
            || {
                svc.current_lyrics()
                    .is_some_and(|d| d.source == "lrclib" && d.offset_ms == 350)
            },
            "BV1new lyrics prefetched with saved offset",
        )
        .await;

        release.notify_one();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(svc.current_lyrics().unwrap().source, "lrclib");

        // Drain earlier events, then update offset.
        while events.try_recv().is_ok() {}
        svc.set_lyric_offset(-200).unwrap();
        assert_eq!(
            store.lock().unwrap().get_lyric_offset("BV1new", "1").unwrap(),
            -200
        );
        assert_eq!(svc.current_lyrics().unwrap().offset_ms, -200);
        let expected = LyricsDocument {
            offset_ms: -200,
            ..doc_new
        };
        assert_eq!(
            events.try_recv().unwrap(),
            DaemonEvent::LyricsChanged(Some(expected))
        );
    }

    #[tokio::test]
    async fn fav_folders_requires_auth_and_sms_login_updates_status_and_epoch() {
        let sms_auth = Arc::new(MockSmsAuth::new());
        let (mut svc, _engine) = build_harness_with_store(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::clone(&sms_auth),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("sms-fav"),
        );
        let mut events = svc.subscribe_events();

        assert!(matches!(
            svc.fetch_fav_folders().await,
            Err(BiliError::NotAuthenticated(_))
        ));

        let key = svc.start_sms_login("86", "13800138000").await.unwrap();
        assert_eq!(key, "mock-captcha-key");

        let epoch_before = svc.auth_epoch();
        let logged_in = AuthStatus {
            logged_in: true,
            uid: Some("9988".into()),
            username: Some("SmsUser".into()),
            avatar_url: None,
            degraded_reason: None,
        };
        *sms_auth.submit_result.lock().unwrap() = Some(Ok(logged_in.clone()));
        let status = svc
            .submit_sms_code("86", "13800138000", "123456", &key)
            .await
            .unwrap();
        assert_eq!(status, logged_in);
        assert!(svc.auth_epoch() > epoch_before);
        assert_eq!(svc.auth_status(), logged_in);
        assert_eq!(
            events.try_recv().unwrap(),
            DaemonEvent::LoginStateChanged(logged_in)
        );
        assert_eq!(svc.fetch_fav_folders().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn shutdown_preserves_live_position_ms_in_queue_snapshot() {
        let paths = unique_temp_paths("shutdown-pos");
        let db_path = paths.data_dir.join("bilitune.db");
        let store = Arc::new(Mutex::new(LibraryStore::open(&db_path).unwrap()));
        let (mut svc, engine) = build_harness_with_store(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::clone(&store),
            paths.clone(),
        );

        let track = mock_track_with_cid("BV1sd1", "10");
        svc.set_queue(vec![track.clone()]);
        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "BV1sd1 loaded",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        engine.position_ms.store(42_500, Ordering::SeqCst);

        let stops_before = engine.stop_calls.load(Ordering::SeqCst);
        svc.shutdown().unwrap();
        assert_eq!(engine.stop_calls.load(Ordering::SeqCst), stops_before + 1);
        assert_eq!(svc.state().status, PlaybackStatus::Idle);
        assert_eq!(svc.state().position_ms, 0);

        let snap = store.lock().unwrap().load_queue_snapshot().unwrap().unwrap();
        assert_eq!(snap.position_ms, 42_500);
        assert_eq!(snap.current_index, Some(0));
        drop(svc);
        drop(store);

        let reopened = Arc::new(Mutex::new(LibraryStore::open(&db_path).unwrap()));
        let restored = PlayerService::new_with_providers(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            reopened,
            Arc::new(MockEngine::new()),
            paths.clone(),
            AppConfig::default(),
        );
        assert_eq!(restored.state().status, PlaybackStatus::Idle);
        assert_eq!(restored.state().current_track, Some(track));
        assert_eq!(restored.state().position_ms, 42_500);

        let _ = fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[tokio::test]
    async fn lyric_offset_update_during_inflight_fetch_is_preserved() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut lyrics = MockLyrics::new();
        lyrics.gate_bvid = Some(("BV1race".into(), Arc::clone(&entered), Arc::clone(&release)));
        let doc = LyricsDocument {
            source: "netease".into(),
            lines: vec![bilitune_core::models::LyricLine {
                time_ms: 1_000,
                text: "Line".into(),
                translation: None,
                words: Vec::new(),
            }],
            offset_ms: 0,
        };
        lyrics
            .by_bvid
            .lock()
            .unwrap()
            .insert("BV1race".into(), Some(doc.clone()));
        let lyrics = Arc::new(lyrics);
        let store = Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap()));

        let (mut svc, _engine) = build_harness_with_store(
            Arc::new(MockResolver::new()),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::clone(&lyrics),
            Arc::clone(&store),
            unique_temp_paths("lyrics-offset-race"),
        );
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track("BV1race")]);

        svc.play_at(0).await.unwrap();
        entered.notified().await;

        svc.set_lyric_offset(750).unwrap();
        while events.try_recv().is_ok() {}

        release.notify_one();
        let emitted = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match events.recv().await.unwrap() {
                    DaemonEvent::LyricsChanged(doc) => return doc,
                    _ => continue,
                }
            }
        })
        .await
        .expect("LyricsChanged emitted after release")
        .expect("LyricsDocument present");

        let expected = LyricsDocument {
            offset_ms: 750,
            ..doc
        };
        assert_eq!(emitted, expected);
        assert_eq!(svc.current_lyrics(), Some(expected));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_lyric_offset("BV1race", "1")
                .unwrap(),
            750
        );
    }

    #[tokio::test]
    async fn recovery_after_mid_song_error_seeks_back_to_breakpoint() {
        let resolver = Arc::new(MockResolver::new());
        let (mut svc, engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("recovery-seek"),
        );
        svc.set_retry_backoffs([Duration::from_millis(10), Duration::from_millis(10)]);
        svc.set_queue(vec![mock_track_with_cid("BV1seek1", "101")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "initial stream loaded",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        // Simulate mid-song progress then stream drop.
        engine.position_ms.store(42_500, Ordering::SeqCst);
        svc.handle_audio_event(AudioEvent::Error("CDN stream reset".into()))
            .await;
        assert_eq!(svc.state().status, PlaybackStatus::Recovering);

        // Wait for recovery reload.
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 2,
            "recovered stream loaded",
        )
        .await;
        // Engine starts new pipeline at 0 before Playing arrives.
        engine.position_ms.store(0, Ordering::SeqCst);

        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        assert_eq!(svc.state().status, PlaybackStatus::Playing);
        assert_eq!(*engine.last_seek_ms.lock().unwrap(), Some(42_500));
        assert_eq!(svc.state().position_ms, 42_500);
    }

    #[tokio::test]
    async fn slow_stream_resolution_exceeding_load_timeout_retries_and_errors() {
        let entered = Arc::new(Notify::new());
        let never_release = Arc::new(Notify::new());
        let mut resolver = MockResolver::new();
        resolver.gate_bvid = Some((
            "BV1slow1".into(),
            Arc::clone(&entered),
            Arc::clone(&never_release),
        ));
        let resolver = Arc::new(resolver);

        let (mut svc, _engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("load-timeout"),
        );
        svc.set_load_timeout(Duration::from_millis(40));
        svc.set_retry_backoffs([Duration::from_millis(10), Duration::from_millis(10)]);
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track_with_cid("BV1slow1", "202")]);

        svc.play_at(0).await.unwrap();

        wait_until(
            || svc.state().status == PlaybackStatus::Error,
            "load timeout exhausts retries and transitions to Error",
        )
        .await;

        assert_eq!(resolver.calls.lock().unwrap().len(), 1 + MAX_RECOVERY_ATTEMPTS);
        let st = svc.state();
        assert_eq!(st.status, PlaybackStatus::Error);
        assert!(
            st.error_message
                .as_deref()
                .is_some_and(|m| m.contains("加载音频流超时")),
            "unexpected error_message: {:?}",
            st.error_message
        );

        let mut saw_recovering = false;
        let mut saw_network_error = false;
        while let Ok(ev) = events.try_recv() {
            match ev {
                DaemonEvent::StateChanged(s) if s.status == PlaybackStatus::Recovering => {
                    saw_recovering = true;
                }
                DaemonEvent::ErrorOccurred { category, message }
                    if category == "network" && message.contains("加载音频流超时") =>
                {
                    saw_network_error = true;
                }
                _ => {}
            }
        }
        assert!(saw_recovering, "expected Recovering state before Error");
        assert!(saw_network_error, "expected network ErrorOccurred event");
    }

    #[tokio::test]
    async fn stuck_buffering_exceeding_timeout_recovers_and_errors_when_budget_exhausted() {
        let resolver = Arc::new(MockResolver::new());
        let (mut svc, engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("buffering-timeout"),
        );
        svc.set_buffering_timeout(Duration::from_millis(40));
        svc.set_retry_backoffs([Duration::from_millis(10), Duration::from_millis(10)]);
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track_with_cid("BV1buf1", "303")]);

        // Initial play -> Playing at 18s.
        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "initial stream loaded",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        engine.position_ms.store(18_000, Ordering::SeqCst);

        // Stuck buffering #1 -> watchdog triggers Recovering -> reload #2 -> seeks back to 18s.
        svc.handle_audio_event(AudioEvent::Buffering(20)).await;
        assert_eq!(svc.state().status, PlaybackStatus::Buffering);

        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 2,
            "buffering timeout triggered recovery reload #1",
        )
        .await;
        engine.position_ms.store(0, Ordering::SeqCst);
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        assert_eq!(*engine.last_seek_ms.lock().unwrap(), Some(18_000));

        // Stuck buffering #2 -> consumes 2nd (final) recovery attempt -> reload #3.
        svc.handle_audio_event(AudioEvent::Buffering(20)).await;
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 3,
            "buffering timeout triggered recovery reload #2",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;

        // Stuck buffering #3 -> budget exhausted -> Error ("缓冲超时").
        svc.handle_audio_event(AudioEvent::Buffering(20)).await;
        wait_until(
            || svc.state().status == PlaybackStatus::Error,
            "buffering timeout after budget exhaustion enters Error",
        )
        .await;
        assert_eq!(svc.state().error_message.as_deref(), Some("缓冲超时"));

        let mut saw_buffering_timeout_err = false;
        while let Ok(ev) = events.try_recv() {
            if let DaemonEvent::ErrorOccurred { category, message } = ev {
                if category == "network" && message == "缓冲超时" {
                    saw_buffering_timeout_err = true;
                }
            }
        }
        assert!(
            saw_buffering_timeout_err,
            "expected network ErrorOccurred for 缓冲超时"
        );
    }

    #[tokio::test]
    async fn set_volume_and_play_mode_emit_live_position_without_jumping_back() {
        let resolver = Arc::new(MockResolver::new());
        let (mut svc, engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("volume-live-pos"),
        );
        let mut events = svc.subscribe_events();
        svc.set_queue(vec![mock_track_with_cid("BV1vol", "101")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "initial track loaded",
        )
        .await;
        svc.handle_audio_event(AudioEvent::StateChanged(PlaybackStatus::Playing))
            .await;
        // Drain earlier events while cached position_ms is still 0.
        while events.try_recv().is_ok() {}

        // Advance engine live position to 42.5s without calling state().
        engine.position_ms.store(42_500, Ordering::SeqCst);

        svc.set_volume(0.65).unwrap();
        let ev1 = events.try_recv().expect("expected StateChanged after set_volume");
        match ev1 {
            DaemonEvent::StateChanged(st) => {
                assert!((st.volume - 0.65).abs() < 1e-6);
                assert_eq!(st.position_ms, 42_500);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        engine.position_ms.store(55_000, Ordering::SeqCst);
        svc.set_play_mode(PlayMode::LoopOne);
        let ev2 = events
            .try_recv()
            .expect("expected StateChanged after set_play_mode");
        match ev2 {
            DaemonEvent::StateChanged(st) => {
                assert_eq!(st.play_mode, PlayMode::LoopOne);
                assert_eq!(st.position_ms, 55_000);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn audio_error_exhausting_recovery_auto_skips_to_next_track() {
        let resolver = Arc::new(MockResolver::new());
        let (mut svc, engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("audio-err-autoskip"),
        );
        svc.set_queue(vec![
            mock_track_with_cid("BV1bad403", "101"),
            mock_track_with_cid("BV1good02", "202"),
        ]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "initial bad track loaded",
        )
        .await;

        // Exhaust MAX_RECOVERY_ATTEMPTS (2 retries) on track 0.
        for retry in 1..=MAX_RECOVERY_ATTEMPTS {
            svc.handle_audio_event(AudioEvent::Error("Forbidden".into()))
                .await;
            let expected_loads = 1 + retry;
            wait_until(
                || engine.loaded_urls.lock().unwrap().len() == expected_loads,
                "recovery reload completed",
            )
            .await;
        }

        // Next error exhausts recovery budget and should auto-skip to track 1.
        svc.handle_audio_event(AudioEvent::Error("Forbidden".into()))
            .await;
        wait_until(
            || {
                svc.state().current_index == Some(1)
                    && engine.loaded_urls.lock().unwrap().len() == 2 + MAX_RECOVERY_ATTEMPTS
            },
            "auto-skipped to second track after recovery exhaustion",
        )
        .await;

        let st = svc.state();
        assert_eq!(st.current_index, Some(1));
        assert_eq!(
            st.current_track.as_ref().map(|t| t.id.bvid.as_str()),
            Some("BV1good02")
        );
    }

    #[tokio::test]
    async fn recovery_retries_rotate_through_backup_urls() {
        let resolver = Arc::new(MockResolver::new());
        let stream = ResolvedStream {
            url: "https://cdn-primary.example/audio.m4s".into(),
            backup_urls: vec![
                "https://cdn-backup-1.example/audio.m4s".into(),
                "https://cdn-backup-2.example/audio.m4s".into(),
            ],
            quality: AudioQuality::K192,
            quality_code: 30280,
            size_bytes: Some(1024),
            headers: test_headers(),
        };
        for _ in 0..3 {
            resolver
                .scripted
                .lock()
                .unwrap()
                .push_back(Ok(stream.clone()));
        }

        let (mut svc, engine) = build_harness_with_store(
            Arc::clone(&resolver),
            Arc::new(MockCovers::new()),
            Arc::new(MockAuth::new()),
            Arc::new(MockSmsAuth::new()),
            Arc::new(MockLyrics::new()),
            Arc::new(Mutex::new(LibraryStore::open_in_memory().unwrap())),
            unique_temp_paths("backup-url-rotation"),
        );
        svc.set_queue(vec![mock_track_with_cid("BV1mirror", "101")]);

        svc.play_at(0).await.unwrap();
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 1,
            "initial primary URL loaded",
        )
        .await;

        svc.handle_audio_event(AudioEvent::Error("Forbidden".into()))
            .await;
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 2,
            "first retry loaded backup URL 1",
        )
        .await;

        svc.handle_audio_event(AudioEvent::Error("Forbidden".into()))
            .await;
        wait_until(
            || engine.loaded_urls.lock().unwrap().len() == 3,
            "second retry loaded backup URL 2",
        )
        .await;

        let loaded = engine.loaded_urls.lock().unwrap().clone();
        assert_eq!(
            loaded,
            vec![
                "https://cdn-primary.example/audio.m4s",
                "https://cdn-backup-1.example/audio.m4s",
                "https://cdn-backup-2.example/audio.m4s",
            ]
        );
    }
}

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bilimusic_core::cache::cover_cache_path;
use bilimusic_core::config::{AppConfig, XdgPaths};
use bilimusic_core::lyrics::active_lyric_index;
use bilimusic_core::models::{
    AudioQuality, AuthStatus, BiliCollection, DeckStyle, FavFolder, ListeningRankEntry,
    ListeningStats, LyricsDocument, PageInfo, PlayMode, PlaybackState, PlaybackStatus, Playlist,
    QrLoginInfo, QrPollStatus, Track, TrackId,
};
use bilimusic_core::storage::LIKED_PLAYLIST_ID;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use crate::client::{ClientEvent, FavItemsPage};
use crate::cover_art::CoverArtCache;
use crate::ui::compute_layout;
use crate::visualizer::{
    ColorPalette, VisualizerState, next_theme, next_visualizer_mode, prev_theme,
    prev_visualizer_mode, theme_label, visualizer_mode_label,
};

pub const SEARCH_PAGE_SIZE: u32 = 42;
pub const RECENT_SEARCHES_LIMIT: usize = 8;
pub const REGION_RCMD_COUNT: u32 = 20;
pub const FAV_PAGE_SIZE: u32 = 20;
pub const HISTORY_LIMIT: u32 = 100;
pub const LYRIC_OFFSET_STEP_MS: i64 = 200;
pub const DEFAULT_SMS_COUNTRY_CID: &str = "86";
const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);
const SEEK_DRAG_THROTTLE: Duration = Duration::from_millis(80);
const QR_POLL_INTERVAL: Duration = Duration::from_secs(2);
const TOAST_DURATION: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Discover,
    Search,
    Library,
    Queue,
    Lyrics,
    Settings,
    Account,
    Pages,
}

impl View {
    pub const ALL: [View; 4] = [
        View::Discover,
        View::Search,
        View::Library,
        View::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            View::Discover => "首页",
            View::Search => "搜索",
            View::Library => "音乐库",
            View::Queue => "播放队列",
            View::Lyrics => "歌词",
            View::Settings => "设置",
            View::Account => "账号",
            View::Pages => "视频分集",
        }
    }

    pub fn hotkey(self) -> char {
        match self {
            View::Discover => '1',
            View::Search => '2',
            View::Library => '3',
            View::Settings => '4',
            View::Account => '5',
            View::Lyrics => 'l',
            View::Queue => 'o',
            View::Pages => 'P',
        }
    }

    pub fn next(self) -> Self {
        match Self::ALL.iter().position(|&v| v == self) {
            Some(idx) => Self::ALL[(idx + 1) % Self::ALL.len()],
            None => View::Discover,
        }
    }

    pub fn prev(self) -> Self {
        match Self::ALL.iter().position(|&v| v == self) {
            Some(idx) => Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()],
            None => View::Settings,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiscoverTab {
    #[default]
    UpNext,
    Toplist,
    RegionRcmd,
}

impl DiscoverTab {
    pub const ALL: [DiscoverTab; 3] = [
        DiscoverTab::UpNext,
        DiscoverTab::Toplist,
        DiscoverTab::RegionRcmd,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DiscoverTab::UpNext => "接下来播放",
            DiscoverTab::Toplist => "热歌榜",
            DiscoverTab::RegionRcmd => "音乐区",
        }
    }

    pub fn next(self) -> Self {
        match self {
            DiscoverTab::UpNext => DiscoverTab::Toplist,
            DiscoverTab::Toplist => DiscoverTab::RegionRcmd,
            DiscoverTab::RegionRcmd => DiscoverTab::UpNext,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            DiscoverTab::UpNext => DiscoverTab::RegionRcmd,
            DiscoverTab::Toplist => DiscoverTab::UpNext,
            DiscoverTab::RegionRcmd => DiscoverTab::Toplist,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchTab {
    #[default]
    Video,
    Playlist,
    Local,
}

impl SearchTab {
    pub const ALL: [SearchTab; 3] = [SearchTab::Video, SearchTab::Playlist, SearchTab::Local];

    pub fn label(self) -> &'static str {
        match self {
            SearchTab::Video => "视频音乐",
            SearchTab::Playlist => "歌单/合集",
            SearchTab::Local => "我的歌单",
        }
    }

    pub fn next(self) -> Self {
        match self {
            SearchTab::Video => SearchTab::Playlist,
            SearchTab::Playlist => SearchTab::Local,
            SearchTab::Local => SearchTab::Video,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            SearchTab::Video => SearchTab::Local,
            SearchTab::Playlist => SearchTab::Video,
            SearchTab::Local => SearchTab::Playlist,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RankingTab {
    #[default]
    Weekly,
    AllTime,
}

impl RankingTab {
    pub const ALL: [RankingTab; 2] = [RankingTab::Weekly, RankingTab::AllTime];

    pub fn label(self) -> &'static str {
        match self {
            RankingTab::Weekly => "最近一周 Top 10",
            RankingTab::AllTime => "所有时间 Top 100",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            RankingTab::Weekly => RankingTab::AllTime,
            RankingTab::AllTime => RankingTab::Weekly,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalSearchSource {
    Liked,
    Playlist(String),
    SavedCollection(String),
    FavFolder(String),
    History,
    Queue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryTab {
    #[default]
    Liked,
    Playlists,
    Favorites,
    History,
    Collections,
}

impl LibraryTab {
    pub const ALL: [LibraryTab; 5] = [
        LibraryTab::Liked,
        LibraryTab::Playlists,
        LibraryTab::Favorites,
        LibraryTab::History,
        LibraryTab::Collections,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LibraryTab::Liked => "我喜欢的",
            LibraryTab::Playlists => "本地歌单",
            LibraryTab::Favorites => "B站收藏夹",
            LibraryTab::History => "最近播放",
            LibraryTab::Collections => "收藏合集",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmsStep {
    InputPhone,
    InputCode,
}

#[derive(Clone, Debug)]
pub struct SmsModalState {
    pub step: SmsStep,
    pub country_cid: String,
    pub phone: String,
    pub phone_cursor: usize,
    pub code: String,
    pub code_cursor: usize,
    pub captcha_key: Option<String>,
    pub submitting: bool,
    pub status_message: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NewPlaylistModalState {
    pub name: String,
    pub cursor: usize,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RenamePlaylistModalState {
    pub playlist_id: i64,
    pub name: String,
    pub cursor: usize,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistPickerMode {
    AddSelected,
    AddPlaying,
    MoveFrom(i64),
}

#[derive(Clone, Debug)]
pub struct AddToPlaylistModalState {
    pub track: Track,
    pub selected: usize,
    pub mode: PlaylistPickerMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsField {
    Theme,
    DeckStyle,
    AvatarStyle,
    DefaultVisualizer,
    PreferredQuality,
    DefaultPlayMode,
    VisualizerFps,
    ShowMiniVisualizer,
    ShowLyricTranslation,
    CoverCacheMaxMb,
    TerminalCmd,
}

impl SettingsField {
    pub const ALL: [SettingsField; 8] = [
        SettingsField::Theme,
        SettingsField::DeckStyle,
        SettingsField::AvatarStyle,
        SettingsField::PreferredQuality,
        SettingsField::DefaultPlayMode,
        SettingsField::ShowLyricTranslation,
        SettingsField::CoverCacheMaxMb,
        SettingsField::TerminalCmd,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsField::Theme => "界面主题",
            SettingsField::DeckStyle => "像素唱机样式",
            SettingsField::AvatarStyle => "个人中心头像",
            SettingsField::DefaultVisualizer => "默认频谱模式",
            SettingsField::VisualizerFps => "频谱帧率",
            SettingsField::ShowMiniVisualizer => "底栏迷你频谱",
            SettingsField::PreferredQuality => "优先音质",
            SettingsField::DefaultPlayMode => "默认播放模式",
            SettingsField::ShowLyricTranslation => "歌词翻译行",
            SettingsField::CoverCacheMaxMb => "封面缓存上限",
            SettingsField::TerminalCmd => "终端启动命令",
        }
    }

    pub fn section(self) -> &'static str {
        match self {
            SettingsField::Theme
            | SettingsField::DeckStyle
            | SettingsField::AvatarStyle
            | SettingsField::DefaultVisualizer
            | SettingsField::VisualizerFps
            | SettingsField::ShowMiniVisualizer => "外观",
            SettingsField::PreferredQuality | SettingsField::DefaultPlayMode => "播放",
            SettingsField::ShowLyricTranslation => "歌词",
            SettingsField::CoverCacheMaxMb | SettingsField::TerminalCmd => "系统",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            SettingsField::Theme => "切换全局配色方案（快捷键 c）",
            SettingsField::DeckStyle => {
                "切换首页 16-bit 像素唱机：小电视 / 糖豆人 / 吃豆人 / 黑胶 / 磁带 / CD（快捷键 V）"
            }
            SettingsField::AvatarStyle => {
                "切换个人中心内置像素头像：耳机笑脸 / 赛博小猫 / 像素幽灵 / 复古机器人 / 黑胶唱片（个人中心按 a）"
            }
            SettingsField::DefaultVisualizer => "",
            SettingsField::VisualizerFps => "",
            SettingsField::ShowMiniVisualizer => "",
            SettingsField::PreferredQuality => "优先请求的流媒体音质（无损/杜比需大会员）",
            SettingsField::DefaultPlayMode => "默认播放队列循环或随机模式（快捷键 s）",
            SettingsField::ShowLyricTranslation => "在歌词栏与歌词页中显示双语翻译（快捷键 t）",
            SettingsField::CoverCacheMaxMb => "本地磁盘专辑封面缓存的最大占用空间",
            SettingsField::TerminalCmd => "点击顶栏卡片封面唤起播放器时执行的终端命令",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    Detach,
    QuitDaemon,
    PlayTrack(Track),
    PlayTracks {
        tracks: Vec<Track>,
        start_index: usize,
    },
    PlayPause,
    Next,
    Previous,
    Seek(u64),
    SetVolume(f64),
    SetPlayMode(PlayMode),
    Enqueue(Track),
    EnqueueMany(Vec<Track>),
    RemoveFromQueue(usize),
    MoveQueueItem { from: usize, to: usize },
    ClearQueue,
    Search { keyword: String, page: u32 },
    SearchCollections { keyword: String, page: u32 },
    LoadVideoDetails(String),
    LoadToplist,
    LoadRegionRcmd { page: u32 },
    StartRoam(String),
    LoadFavFolders,
    LoadFavItems { folder: FavFolder, page: u32 },
    ImportFavFolder(FavFolder),
    LoadPlaylists,
    LoadPlaylistTracks(i64),
    CreatePlaylist(String),
    DeletePlaylist(i64),
    RenamePlaylist {
        playlist_id: i64,
        name: String,
    },
    AddToPlaylist {
        playlist_id: i64,
        playlist_name: String,
        track: Track,
    },
    MoveTrackToPlaylist {
        from_playlist_id: i64,
        to_playlist_id: i64,
        to_playlist_name: String,
        track: Track,
    },
    RemoveFromPlaylist {
        playlist_id: i64,
        bvid: String,
        cid: String,
    },
    LoadSavedCollections,
    LoadLocalSearchIndex,
    LoadListeningStats,
    ToggleSaveCollection(BiliCollection),
    RemoveSavedCollection(String),
    ToggleLike(Track),
    LoadHistory,
    SetLyricOffset(i64),
    StartQrLogin,
    StartSmsLogin { country_cid: String, phone: String },
    SubmitSmsCode {
        country_cid: String,
        phone: String,
        code: String,
        captcha_key: String,
    },
    Logout,
    UpdateConfig(AppConfig),
}

#[derive(Clone, Debug)]
pub struct QrModalState {
    pub info: Option<QrLoginInfo>,
    pub status: QrPollStatus,
    pub error: Option<String>,
    pub loading: bool,
    pub last_poll: Instant,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub message: String,
    pub is_error: bool,
    pub expires_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClickTarget {
    ListRow,
}

pub struct App {
    pub view: View,
    pub prev_view: View,
    pub pages_return_view: View,
    pub library_tab: LibraryTab,
    pub connected: bool,
    pub playback: PlaybackState,
    pub pre_mute_volume: f64,
    pub queue: Vec<Track>,
    pub current_index: Option<usize>,
    pub cover_path: Option<String>,
    pub covers_dir: Option<PathBuf>,
    pub cover_art: CoverArtCache,
    pub auth_status: AuthStatus,
    pub config: AppConfig,
    pub visualizer: VisualizerState,
    pub deck_style: DeckStyle,
    pub deck_step: u32,
    deck_subtick: u8,
    pub kitty_graphics: bool,
    pub lyrics: Option<LyricsDocument>,
    pub lyrics_cursor: Option<usize>,

    // Discover state
    pub discover_tab: DiscoverTab,
    pub toplist_tracks: Vec<Track>,
    pub toplist_selected: usize,
    pub toplist_loading: bool,
    pub region_tracks: Vec<Track>,
    pub region_selected: usize,
    pub region_page: u32,
    pub region_loading: bool,

    // Search state
    pub search_tab: SearchTab,
    pub search_query: String,
    pub search_cursor: usize,
    pub search_focused: bool,
    pub search_page: u32,
    pub search_results: Vec<Track>,
    pub search_selected: usize,
    pub search_collections: Vec<BiliCollection>,
    pub search_collection_selected: usize,
    pub search_active_collection: Option<BiliCollection>,
    pub search_collection_track_selected: usize,
    pub search_empty_selected: usize,
    pub search_local_selected: usize,
    pub search_loading: bool,
    pub search_request_id: u64,
    pub recent_searches: Vec<String>,

    // Queue state
    pub queue_selected: usize,

    // Multi-P state
    pub multip_track: Option<Track>,
    pub multip_pages: Vec<PageInfo>,
    pub multip_selected: usize,
    pub multip_loading: bool,

    // Liked state
    pub liked_tracks: Vec<Track>,
    pub liked_keys: HashSet<TrackId>,
    pub liked_selected: usize,
    pub liked_loading: bool,

    // Bilibili Favorites state
    pub fav_folders: Vec<FavFolder>,
    pub fav_folder_selected: usize,
    pub fav_active_folder: Option<FavFolder>,
    pub fav_items: Vec<Track>,
    pub fav_item_selected: usize,
    pub fav_page: u32,
    pub fav_has_more: bool,
    pub fav_loading: bool,

    // Local Playlists state
    pub playlists: Vec<Playlist>,
    pub playlist_selected: usize,
    pub playlist_active: Option<Playlist>,
    pub playlist_tracks: Vec<Track>,
    pub all_playlist_tracks: Vec<(i64, String, Vec<Track>)>,
    pub all_fav_folder_tracks: Vec<(i64, String, Vec<Track>)>,
    pub playlist_track_selected: usize,
    pub playlists_loading: bool,

    // History state
    pub history_tracks: Vec<Track>,
    pub history_selected: usize,
    pub history_loading: bool,

    // Account / personal listening archive & rankings
    pub ranking_tab: RankingTab,
    pub listening_stats: ListeningStats,
    pub listening_stats_loading: bool,
    pub ranking_selected: usize,

    // Saved Collections state
    pub saved_collections: Vec<BiliCollection>,
    pub saved_collection_ids: HashSet<String>,
    pub saved_collection_selected: usize,
    pub saved_collection_active: Option<BiliCollection>,
    pub saved_collection_track_selected: usize,
    pub saved_collections_loading: bool,

    // Settings state
    pub settings_selected: usize,
    pub editing_terminal_cmd: bool,
    pub terminal_cmd_input: String,
    pub terminal_cmd_cursor: usize,

    // Overlays & modals
    pub lyrics_view_open: bool,
    pub fullscreen_visualizer: bool,
    pub help_open: bool,
    pub queue_modal_open: bool,
    pub qr_modal: Option<QrModalState>,
    pub qr_request_id: u64,
    pub sms_modal: Option<SmsModalState>,
    pub sms_request_id: u64,
    pub new_playlist_modal: Option<NewPlaylistModalState>,
    pub rename_playlist_modal: Option<RenamePlaylistModalState>,
    pub add_to_playlist_modal: Option<AddToPlaylistModalState>,
    pub toast: Option<Toast>,

    // Input tracking
    last_click: Option<(Instant, ClickTarget, usize)>,
    last_seek_drag: Option<Instant>,
}

impl App {
    pub fn new(config: AppConfig) -> Self {
        let visualizer = VisualizerState::new(config.default_visualizer, config.theme);
        let deck_style = config.deck_style;
        let covers_dir = XdgPaths::resolve().ok().map(|p| p.covers_dir());
        Self {
            view: View::Discover,
            prev_view: View::Discover,
            pages_return_view: View::Discover,
            library_tab: LibraryTab::Liked,
            connected: true,
            playback: PlaybackState::default(),
            pre_mute_volume: 1.0,
            queue: Vec::new(),
            current_index: None,
            cover_path: None,
            covers_dir,
            cover_art: CoverArtCache::new(),
            auth_status: AuthStatus::default(),
            config,
            visualizer,
            deck_style,
            deck_step: 0,
            deck_subtick: 0,
            kitty_graphics: false,
            lyrics: None,
            lyrics_cursor: None,
            discover_tab: DiscoverTab::UpNext,
            toplist_tracks: Vec::new(),
            toplist_selected: 0,
            toplist_loading: false,
            region_tracks: Vec::new(),
            region_selected: 0,
            region_page: 1,
            region_loading: false,
            search_tab: SearchTab::Video,
            search_query: String::new(),
            search_cursor: 0,
            search_focused: false,
            search_page: 1,
            search_results: Vec::new(),
            search_selected: 0,
            search_collections: Vec::new(),
            search_collection_selected: 0,
            search_active_collection: None,
            search_collection_track_selected: 0,
            search_empty_selected: 0,
            search_local_selected: 0,
            search_loading: false,
            search_request_id: 0,
            recent_searches: Vec::new(),
            queue_selected: 0,
            multip_track: None,
            multip_pages: Vec::new(),
            multip_selected: 0,
            multip_loading: false,
            liked_tracks: Vec::new(),
            liked_keys: HashSet::new(),
            liked_selected: 0,
            liked_loading: false,
            fav_folders: Vec::new(),
            fav_folder_selected: 0,
            fav_active_folder: None,
            fav_items: Vec::new(),
            fav_item_selected: 0,
            fav_page: 1,
            fav_has_more: false,
            fav_loading: false,
            playlists: Vec::new(),
            playlist_selected: 0,
            playlist_active: None,
            playlist_tracks: Vec::new(),
            all_playlist_tracks: Vec::new(),
            all_fav_folder_tracks: Vec::new(),
            playlist_track_selected: 0,
            playlists_loading: false,
            history_tracks: Vec::new(),
            history_selected: 0,
            history_loading: false,
            ranking_tab: RankingTab::Weekly,
            listening_stats: ListeningStats::default(),
            listening_stats_loading: false,
            ranking_selected: 0,
            saved_collections: Vec::new(),
            saved_collection_ids: HashSet::new(),
            saved_collection_selected: 0,
            saved_collection_active: None,
            saved_collection_track_selected: 0,
            saved_collections_loading: false,
            settings_selected: 0,
            editing_terminal_cmd: false,
            terminal_cmd_input: String::new(),
            terminal_cmd_cursor: 0,
            lyrics_view_open: false,
            fullscreen_visualizer: false,
            help_open: false,
            queue_modal_open: false,
            qr_modal: None,
            qr_request_id: 0,
            sms_modal: None,
            sms_request_id: 0,
            new_playlist_modal: None,
            rename_playlist_modal: None,
            add_to_playlist_modal: None,
            toast: None,
            last_click: None,
            last_seek_drag: None,
        }
    }

    pub fn search_showing_hot_tracks(&self) -> bool {
        self.view == View::Search
            && self.search_tab == SearchTab::Video
            && self.search_results.is_empty()
            && !self.search_loading
            && !self.toplist_tracks.is_empty()
    }

    /// Filter local library collections (`我喜欢的`, active local playlist, `最近播放`, `播放队列`)
    /// by the current search query (case-insensitive substring match on title, artist, or part).
    pub fn local_search_matches(&self) -> Vec<(Track, LocalSearchSource)> {
        let q = self.search_query.trim().to_lowercase();
        let mut out = Vec::new();

        let matches_query = |t: &Track, source_name: &str| -> bool {
            q.is_empty()
                || t.title.to_lowercase().contains(&q)
                || t.artist.name.to_lowercase().contains(&q)
                || t.part_title
                    .as_deref()
                    .is_some_and(|p| p.to_lowercase().contains(&q))
                || source_name.to_lowercase().contains(&q)
        };

        let mut push_bucket = |tracks: &[Track], source_name: &str, source: LocalSearchSource| {
            let mut seen_in_source = HashSet::new();
            for t in tracks {
                if !seen_in_source.insert(t.id.clone()) {
                    continue;
                }
                if matches_query(t, source_name) {
                    out.push((t.clone(), source.clone()));
                }
            }
        };

        // 1. 我喜欢的
        push_bucket(&self.liked_tracks, "我喜欢的", LocalSearchSource::Liked);

        // 2. 全部本地自建歌单（含花花、杰伦等所有歌单，按各自歌单名分别展示）
        if !self.all_playlist_tracks.is_empty() {
            for (_pid, name, tracks) in &self.all_playlist_tracks {
                push_bucket(tracks, name, LocalSearchSource::Playlist(name.clone()));
            }
        } else if let Some(pl) = &self.playlist_active {
            push_bucket(
                &self.playlist_tracks,
                &pl.name,
                LocalSearchSource::Playlist(pl.name.clone()),
            );
        }

        // 3. 收藏合集
        for col in &self.saved_collections {
            push_bucket(
                &col.tracks,
                &col.title,
                LocalSearchSource::SavedCollection(col.title.clone()),
            );
        }

        // 4. B站收藏夹（已浏览过的收藏夹 + 当前打开的收藏夹）
        if !self.all_fav_folder_tracks.is_empty() {
            for (_fid, title, tracks) in &self.all_fav_folder_tracks {
                push_bucket(tracks, title, LocalSearchSource::FavFolder(title.clone()));
            }
        } else if let Some(folder) = &self.fav_active_folder {
            push_bucket(
                &self.fav_items,
                &folder.title,
                LocalSearchSource::FavFolder(folder.title.clone()),
            );
        }

        // 5. 最近播放
        push_bucket(&self.history_tracks, "最近播放", LocalSearchSource::History);

        // 6. 播放队列
        push_bucket(&self.queue, "播放队列", LocalSearchSource::Queue);

        out
    }

    pub fn switch_search_tab(&mut self, tab: SearchTab) -> Action {
        if self.search_tab == tab {
            return Action::None;
        }
        self.search_tab = tab;
        self.search_selected = 0;
        self.search_collection_selected = 0;
        self.search_active_collection = None;
        self.search_collection_track_selected = 0;
        self.search_local_selected = 0;
        if tab == SearchTab::Local {
            self.search_loading = false;
            return Action::LoadLocalSearchIndex;
        }
        if !self.search_query.trim().is_empty() {
            self.begin_search(1)
        } else {
            Action::None
        }
    }

    #[allow(dead_code)]
    pub fn is_text_input_focused(&self) -> bool {
        self.search_focused
            || self.editing_terminal_cmd
            || self.sms_modal.is_some()
            || self.new_playlist_modal.is_some()
            || self.rename_playlist_modal.is_some()
    }

    pub fn custom_playlists(&self) -> Vec<&Playlist> {
        self.playlists
            .iter()
            .filter(|p| !p.is_builtin_liked)
            .collect()
    }

    pub fn picker_playlists(&self) -> Vec<&Playlist> {
        let exclude_id = match self.add_to_playlist_modal.as_ref().map(|m| m.mode) {
            Some(PlaylistPickerMode::MoveFrom(id)) => Some(id),
            _ => None,
        };
        self.playlists
            .iter()
            .filter(|p| !p.is_builtin_liked && Some(p.id) != exclude_id)
            .collect()
    }

    pub fn set_toast(&mut self, message: impl Into<String>, is_error: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            is_error,
            expires_at: Instant::now() + TOAST_DURATION,
        });
    }

    pub fn apply_config(&mut self, config: AppConfig) {
        self.visualizer.set_palette(config.theme);
        self.visualizer.mode = config.default_visualizer;
        self.deck_style = config.deck_style;
        self.config = config;
    }

    pub fn is_muted(&self) -> bool {
        self.playback.volume <= 0.001
    }

    pub fn toggle_mute(&mut self) -> Action {
        if self.playback.volume > 0.001 {
            self.pre_mute_volume = self.playback.volume;
            self.playback.volume = 0.0;
            self.set_toast("已静音", false);
            Action::SetVolume(0.0)
        } else {
            let restored = self.pre_mute_volume.clamp(0.2, 1.0);
            self.playback.volume = restored;
            let pct = (restored * 100.0).round() as u32;
            self.set_toast(format!("已取消静音（音量 {pct}%）"), false);
            Action::SetVolume(restored)
        }
    }

    pub fn cycle_play_mode(&mut self) -> Action {
        let next_mode = next_play_mode(self.playback.play_mode);
        self.playback.play_mode = next_mode;
        self.set_toast(format!("播放模式：{}", play_mode_label(next_mode)), false);
        Action::SetPlayMode(next_mode)
    }

    pub fn record_recent_search(&mut self, query: &str) {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return;
        }
        self.recent_searches.retain(|q| q != trimmed);
        self.recent_searches.insert(0, trimmed.to_string());
        self.recent_searches.truncate(RECENT_SEARCHES_LIMIT);
    }

    pub fn resolve_cover_path_if_missing(&mut self) {
        if self.cover_path.is_some() {
            return;
        }
        let (Some(covers_dir), Some(track)) = (&self.covers_dir, &self.playback.current_track)
        else {
            return;
        };
        if track.cover_url.trim().is_empty() {
            return;
        }
        let candidate = cover_cache_path(covers_dir, &track.cover_url);
        if candidate.is_file() {
            self.cover_path = Some(candidate.to_string_lossy().into_owned());
        }
    }

    pub fn apply_playback_state(&mut self, state: PlaybackState) {
        let prev_id = self.playback.current_track.as_ref().map(|t| t.id.clone());
        let next_id = state.current_track.as_ref().map(|t| t.id.clone());
        if prev_id != next_id {
            self.cover_path = None;
        }
        self.current_index = state.current_index;
        self.playback = state;
        self.resolve_cover_path_if_missing();
    }

    pub fn apply_signal(&mut self, event: ClientEvent) {
        match event {
            ClientEvent::StateChanged(state) => {
                self.apply_playback_state(state);
            }
            ClientEvent::MetadataChanged { track, cover_path } => {
                self.playback.current_track = track;
                self.cover_path = if cover_path.is_empty() {
                    None
                } else {
                    Some(cover_path)
                };
                self.resolve_cover_path_if_missing();
            }
            ClientEvent::QueueChanged {
                items,
                current_index,
            } => {
                self.queue = items;
                self.current_index = current_index;
                clamp_selection(&mut self.queue_selected, self.queue.len());
            }
            ClientEvent::PlaylistChanged => {}
            ClientEvent::LyricsChanged(doc) => {
                self.lyrics = doc;
                self.lyrics_cursor = None;
            }
            ClientEvent::VisualizerFrame(frame) => {
                self.visualizer.push_frame(frame);
            }
            ClientEvent::LoginStateChanged(status) => {
                let logged_in = status.logged_in;
                self.auth_status = status;
                if !logged_in {
                    self.clear_favorites();
                }
            }
            ClientEvent::SessionReplaced { .. } => {}
            ClientEvent::ErrorOccurred { category, message } => {
                self.set_toast(
                    format!("{}：{message}", error_category_label(&category)),
                    true,
                );
            }
            ClientEvent::DaemonLost => {
                self.connected = false;
            }
            ClientEvent::DaemonAppeared => {}
        }
    }

    pub fn apply_search_results(&mut self, req_id: u64, res: Result<Vec<Track>, String>) {
        if req_id != self.search_request_id {
            return;
        }
        self.search_loading = false;
        match res {
            Ok(tracks) => {
                let count = tracks.len();
                self.search_results = tracks;
                self.search_selected = 0;
                if count == 0 {
                    self.set_toast("未找到相关结果", false);
                }
            }
            Err(err) => {
                self.set_toast(err, true);
            }
        }
    }

    pub fn apply_search_collections(
        &mut self,
        req_id: u64,
        res: Result<Vec<BiliCollection>, String>,
    ) {
        if req_id != self.search_request_id {
            return;
        }
        self.search_loading = false;
        match res {
            Ok(cols) => {
                let count = cols.len();
                self.search_collections = cols;
                self.search_collection_selected = 0;
                self.search_active_collection = None;
                self.search_collection_track_selected = 0;
                if count == 0 {
                    self.set_toast("未找到包含该歌曲的 UP 主合集", false);
                }
            }
            Err(err) => {
                self.set_toast(err, true);
            }
        }
    }

    pub fn apply_video_details(&mut self, res: Result<(Track, Vec<PageInfo>), String>) {
        self.multip_loading = false;
        match res {
            Ok((track, pages)) => {
                self.multip_track = Some(track);
                self.multip_pages = pages;
                self.multip_selected = 0;
            }
            Err(err) => {
                self.set_toast(err, true);
            }
        }
    }

    pub fn apply_toplist(&mut self, res: Result<Vec<Track>, String>) {
        self.toplist_loading = false;
        match res {
            Ok(tracks) => {
                let empty = tracks.is_empty();
                self.toplist_tracks = tracks;
                self.toplist_selected = 0;
                self.search_empty_selected = 0;
                if empty {
                    self.set_toast("热歌榜暂无数据", false);
                }
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_region_rcmd(&mut self, page: u32, res: Result<Vec<Track>, String>) {
        self.region_loading = false;
        match res {
            Ok(tracks) => {
                self.region_page = page.max(1);
                let empty = tracks.is_empty();
                self.region_tracks = tracks;
                self.region_selected = 0;
                if empty {
                    self.set_toast("音乐区推荐暂无更多数据", false);
                }
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_fav_folders(&mut self, res: Result<Vec<FavFolder>, String>) {
        self.fav_loading = false;
        match res {
            Ok(folders) => {
                let empty = folders.is_empty();
                self.fav_folders = folders;
                clamp_selection(&mut self.fav_folder_selected, self.fav_folders.len());
                if empty {
                    self.set_toast("未找到收藏夹", false);
                }
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_fav_items(
        &mut self,
        folder_id: i64,
        page: u32,
        res: Result<FavItemsPage, String>,
    ) {
        self.fav_loading = false;
        if self.fav_active_folder.as_ref().map(|f| f.id) != Some(folder_id) {
            return;
        }
        match res {
            Ok(data) => {
                self.fav_page = page.max(1);
                self.fav_has_more = data.has_more;
                self.fav_items = data.items;
                self.fav_item_selected = 0;
                if let Some(folder) = &self.fav_active_folder {
                    let title = folder.title.clone();
                    if let Some(entry) = self
                        .all_fav_folder_tracks
                        .iter_mut()
                        .find(|(fid, _, _)| *fid == folder_id)
                    {
                        entry.1 = title;
                        if page <= 1 {
                            entry.2 = self.fav_items.clone();
                        } else {
                            for t in &self.fav_items {
                                if !entry.2.iter().any(|x| x.id == t.id) {
                                    entry.2.push(t.clone());
                                }
                            }
                        }
                    } else {
                        self.all_fav_folder_tracks
                            .push((folder_id, title, self.fav_items.clone()));
                    }
                }
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn clear_favorites(&mut self) {
        self.fav_folders.clear();
        self.fav_folder_selected = 0;
        self.fav_active_folder = None;
        self.fav_items.clear();
        self.fav_item_selected = 0;
        self.fav_page = 1;
        self.fav_has_more = false;
        self.fav_loading = false;
    }

    pub fn apply_playlists(&mut self, res: Result<Vec<Playlist>, String>) {
        if self.playlist_active.is_none() {
            self.playlists_loading = false;
        }
        match res {
            Ok(lists) => {
                if let Some(active) = self.playlist_active.as_mut() {
                    if let Some(updated) = lists.iter().find(|p| p.id == active.id) {
                        *active = updated.clone();
                    } else {
                        self.playlist_active = None;
                        self.playlist_tracks.clear();
                        self.playlist_track_selected = 0;
                        self.playlists_loading = false;
                    }
                }
                self.playlists = lists;
                let custom_len = self.custom_playlists().len();
                clamp_selection(&mut self.playlist_selected, custom_len);
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_saved_collections(&mut self, res: Result<Vec<BiliCollection>, String>) {
        self.saved_collections_loading = false;
        match res {
            Ok(cols) => {
                self.saved_collection_ids = cols.iter().map(|c| c.id.clone()).collect();
                if let Some(active) = self.saved_collection_active.as_mut() {
                    if let Some(updated) = cols.iter().find(|c| c.id == active.id) {
                        *active = updated.clone();
                        clamp_selection(
                            &mut self.saved_collection_track_selected,
                            active.tracks.len(),
                        );
                    } else {
                        self.saved_collection_active = None;
                        self.saved_collection_track_selected = 0;
                    }
                }
                self.saved_collections = cols;
                clamp_selection(
                    &mut self.saved_collection_selected,
                    self.saved_collections.len(),
                );
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_collection_save_toggled(
        &mut self,
        collection_id: String,
        title: String,
        res: Result<bool, String>,
    ) {
        match res {
            Ok(saved) => {
                if saved {
                    self.saved_collection_ids.insert(collection_id);
                    self.set_toast(format!("已收藏合集：{title}"), false);
                } else {
                    self.saved_collection_ids.remove(&collection_id);
                    self.set_toast(format!("已取消收藏合集：{title}"), false);
                }
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_liked_tracks(&mut self, res: Result<Vec<Track>, String>) {
        self.liked_loading = false;
        match res {
            Ok(tracks) => {
                self.liked_keys = tracks.iter().map(|t| t.id.clone()).collect();
                self.liked_tracks = tracks;
                clamp_selection(&mut self.liked_selected, self.liked_tracks.len());
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_all_playlist_tracks(&mut self, entries: Vec<(i64, String, Vec<Track>)>) {
        self.all_playlist_tracks = entries;
        let len = self.local_search_matches().len();
        clamp_selection(&mut self.search_local_selected, len);
    }

    pub fn apply_playlist_tracks(&mut self, playlist_id: i64, res: Result<Vec<Track>, String>) {
        if playlist_id == LIKED_PLAYLIST_ID {
            self.apply_liked_tracks(res.clone());
        } else if let Ok(tracks) = &res {
            let pl_name = self
                .playlists
                .iter()
                .find(|p| p.id == playlist_id)
                .map(|p| p.name.clone())
                .or_else(|| {
                    self.playlist_active
                        .as_ref()
                        .filter(|p| p.id == playlist_id)
                        .map(|p| p.name.clone())
                });
            if let Some(name) = pl_name {
                if let Some(entry) = self
                    .all_playlist_tracks
                    .iter_mut()
                    .find(|(pid, _, _)| *pid == playlist_id)
                {
                    entry.1 = name;
                    entry.2 = tracks.clone();
                } else {
                    self.all_playlist_tracks
                        .push((playlist_id, name, tracks.clone()));
                }
            }
        }
        if self.playlist_active.as_ref().map(|p| p.id) == Some(playlist_id) {
            self.playlists_loading = false;
            match res {
                Ok(tracks) => {
                    self.playlist_tracks = tracks;
                    clamp_selection(&mut self.playlist_track_selected, self.playlist_tracks.len());
                }
                Err(err) => self.set_toast(err, true),
            }
        }
    }

    pub fn apply_like_toggled(&mut self, track_id: TrackId, res: Result<bool, String>) {
        let title_hint = self
            .playback
            .current_track
            .as_ref()
            .filter(|t| t.id == track_id)
            .or_else(|| self.queue.iter().find(|t| t.id == track_id))
            .or_else(|| self.liked_tracks.iter().find(|t| t.id == track_id))
            .or_else(|| self.search_results.iter().find(|t| t.id == track_id))
            .or_else(|| self.toplist_tracks.iter().find(|t| t.id == track_id))
            .or_else(|| self.region_tracks.iter().find(|t| t.id == track_id))
            .map(|t| t.title.clone());
        match res {
            Ok(liked) => {
                if liked {
                    self.liked_keys.insert(track_id);
                    let msg = match title_hint {
                        Some(title) => format!("已加入我喜欢的：{title}"),
                        None => "已加入我喜欢的".into(),
                    };
                    self.set_toast(msg, false);
                } else {
                    self.liked_keys.remove(&track_id);
                    let msg = match title_hint {
                        Some(title) => format!("已取消喜欢：{title}"),
                        None => "已取消喜欢".into(),
                    };
                    self.set_toast(msg, false);
                }
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn active_ranking_entries(&self) -> &[ListeningRankEntry] {
        match self.ranking_tab {
            RankingTab::Weekly => &self.listening_stats.weekly_top,
            RankingTab::AllTime => &self.listening_stats.all_time_top,
        }
    }

    pub fn apply_listening_stats(&mut self, res: Result<ListeningStats, String>) {
        self.listening_stats_loading = false;
        match res {
            Ok(stats) => {
                self.listening_stats = stats;
                let len = self.active_ranking_entries().len();
                clamp_selection(&mut self.ranking_selected, len);
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_history(&mut self, res: Result<Vec<Track>, String>) {
        self.history_loading = false;
        match res {
            Ok(tracks) => {
                self.history_tracks = tracks;
                clamp_selection(&mut self.history_selected, self.history_tracks.len());
            }
            Err(err) => self.set_toast(err, true),
        }
    }

    pub fn apply_sms_code_sent(&mut self, req_id: u64, res: Result<String, String>) {
        if req_id != self.sms_request_id {
            return;
        }
        let Some(modal) = self.sms_modal.as_mut() else {
            return;
        };
        modal.submitting = false;
        match res {
            Ok(captcha_key) => {
                modal.captcha_key = Some(captcha_key);
                modal.step = SmsStep::InputCode;
                modal.code.clear();
                modal.code_cursor = 0;
                modal.error = None;
                modal.status_message = Some("验证码已发送，请输入 6 位短信验证码".into());
            }
            Err(err) => {
                modal.status_message = None;
                modal.error = Some(err);
            }
        }
    }

    pub fn apply_sms_login_result(&mut self, req_id: u64, res: Result<AuthStatus, String>) {
        if req_id != self.sms_request_id {
            return;
        }
        match res {
            Ok(status) => {
                self.auth_status = status;
                self.sms_modal = None;
                self.set_toast("短信登录成功！", false);
            }
            Err(err) => {
                if let Some(modal) = self.sms_modal.as_mut() {
                    modal.submitting = false;
                    modal.status_message = None;
                    modal.error = Some(err);
                }
            }
        }
    }

    pub fn apply_qr_generated(&mut self, req_id: u64, res: Result<QrLoginInfo, String>) {
        if req_id != self.qr_request_id {
            return;
        }
        let Some(modal) = self.qr_modal.as_mut() else {
            return;
        };
        modal.loading = false;
        modal.last_poll = Instant::now();
        match res {
            Ok(info) => {
                modal.info = Some(info);
                modal.status = QrPollStatus::Waiting;
                modal.error = None;
            }
            Err(err) => {
                modal.error = Some(err);
            }
        }
    }

    pub fn apply_qr_poll(&mut self, req_id: u64, res: Result<QrPollStatus, String>) {
        if req_id != self.qr_request_id {
            return;
        }
        let mut logged_in_now = false;
        if let Some(modal) = self.qr_modal.as_mut() {
            match res {
                Ok(status) => {
                    modal.status = status;
                    modal.error = None;
                    if status == QrPollStatus::Success {
                        logged_in_now = true;
                    }
                }
                Err(err) => {
                    modal.error = Some(err);
                }
            }
        }
        if logged_in_now {
            self.qr_modal = None;
            self.set_toast("登录成功！", false);
        }
    }

    pub fn take_due_qr_poll(&mut self) -> Option<(u64, String)> {
        let modal = self.qr_modal.as_mut()?;
        if modal.loading {
            return None;
        }
        if !matches!(modal.status, QrPollStatus::Waiting | QrPollStatus::Scanned) {
            return None;
        }
        let info = modal.info.as_ref()?;
        if modal.last_poll.elapsed() < QR_POLL_INTERVAL {
            return None;
        }
        modal.last_poll = Instant::now();
        Some((self.qr_request_id, info.qrcode_key.clone()))
    }

    pub fn tick(&mut self) {
        if let Some(toast) = &self.toast {
            if Instant::now() >= toast.expires_at {
                self.toast = None;
            }
        }
        // Advance 16-bit pixel deck rotation every 2 ticks (100ms, ~10 FPS) when playing or previewing in Settings.
        if self.playback.status == PlaybackStatus::Playing || self.view == View::Settings {
            self.deck_subtick = self.deck_subtick.wrapping_add(1);
            if self.deck_subtick >= 2 {
                self.deck_subtick = 0;
                self.deck_step = self.deck_step.wrapping_add(1);
            }
        }
    }

    pub fn auto_load_current_view(&mut self) -> Action {
        self.auto_load_for_view(self.view)
    }

    pub fn switch_view(&mut self, target: View) -> Action {
        if self.view != target {
            self.prev_view = self.view;
            self.view = target;
            self.editing_terminal_cmd = false;
            self.search_focused = false;
            self.lyrics_cursor = None;
            if target == View::Library {
                if self.library_tab == LibraryTab::Playlists {
                    self.playlist_active = None;
                    self.playlist_tracks.clear();
                    self.playlist_track_selected = 0;
                } else if self.library_tab == LibraryTab::Collections {
                    self.saved_collection_active = None;
                    self.saved_collection_track_selected = 0;
                }
            }
            return self.auto_load_for_view(target);
        }
        Action::None
    }

    pub fn switch_library_tab(&mut self, tab: LibraryTab) -> Action {
        self.library_tab = tab;
        if tab == LibraryTab::Playlists {
            self.playlist_active = None;
            self.playlist_tracks.clear();
            self.playlist_track_selected = 0;
        } else if tab == LibraryTab::Collections {
            self.saved_collection_active = None;
            self.saved_collection_track_selected = 0;
        }
        self.auto_load_for_view(View::Library)
    }

    pub fn home_showing_queue(&self) -> bool {
        self.discover_tab == DiscoverTab::UpNext && !self.queue.is_empty()
    }

    fn auto_load_for_view(&mut self, target: View) -> Action {
        match target {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext | DiscoverTab::Toplist
                    if self.toplist_tracks.is_empty() && !self.toplist_loading =>
                {
                    self.toplist_loading = true;
                    Action::LoadToplist
                }
                DiscoverTab::RegionRcmd
                    if self.region_tracks.is_empty() && !self.region_loading =>
                {
                    self.region_loading = true;
                    Action::LoadRegionRcmd {
                        page: self.region_page.max(1),
                    }
                }
                _ => Action::None,
            },
            View::Library => match self.library_tab {
                LibraryTab::Liked => {
                    self.liked_loading = true;
                    Action::LoadPlaylistTracks(LIKED_PLAYLIST_ID)
                }
                LibraryTab::Playlists => {
                    if let Some(pl) = &self.playlist_active {
                        self.playlists_loading = true;
                        Action::LoadPlaylistTracks(pl.id)
                    } else {
                        self.playlists_loading = true;
                        Action::LoadPlaylists
                    }
                }
                LibraryTab::Favorites => {
                    if !self.auth_status.logged_in {
                        Action::None
                    } else if self.fav_folders.is_empty() && !self.fav_loading {
                        self.fav_loading = true;
                        Action::LoadFavFolders
                    } else {
                        Action::None
                    }
                }
                LibraryTab::History => {
                    self.history_loading = true;
                    Action::LoadHistory
                }
                LibraryTab::Collections => {
                    self.saved_collections_loading = true;
                    Action::LoadSavedCollections
                }
            },
            View::Account => {
                self.listening_stats_loading = true;
                Action::LoadListeningStats
            }
            _ => Action::None,
        }
    }

    pub fn open_qr_modal(&mut self) -> Action {
        self.sms_modal = None;
        self.qr_request_id = self.qr_request_id.wrapping_add(1);
        self.qr_modal = Some(QrModalState {
            info: None,
            status: QrPollStatus::Waiting,
            error: None,
            loading: true,
            last_poll: Instant::now(),
        });
        Action::StartQrLogin
    }

    pub fn open_sms_modal(&mut self) {
        self.qr_modal = None;
        self.qr_request_id = self.qr_request_id.wrapping_add(1);
        self.sms_request_id = self.sms_request_id.wrapping_add(1);
        self.sms_modal = Some(SmsModalState {
            step: SmsStep::InputPhone,
            country_cid: DEFAULT_SMS_COUNTRY_CID.into(),
            phone: String::new(),
            phone_cursor: 0,
            code: String::new(),
            code_cursor: 0,
            captcha_key: None,
            submitting: false,
            status_message: None,
            error: None,
        });
    }

    pub fn open_new_playlist_modal(&mut self) {
        self.new_playlist_modal = Some(NewPlaylistModalState {
            name: String::new(),
            cursor: 0,
            error: None,
        });
    }

    fn open_rename_playlist_modal(&mut self) -> Action {
        if self.view != View::Library
            || self.library_tab != LibraryTab::Playlists
            || self.playlist_active.is_some()
        {
            return Action::None;
        }
        let Some(pl) = self.custom_playlists().get(self.playlist_selected).copied() else {
            self.set_toast("暂无可重命名的本地歌单，按 N 可新建", false);
            return Action::None;
        };
        let cursor = pl.name.chars().count();
        self.rename_playlist_modal = Some(RenamePlaylistModalState {
            playlist_id: pl.id,
            name: pl.name.clone(),
            cursor,
            error: None,
        });
        Action::None
    }

    fn open_add_selected_to_playlist_modal(&mut self) -> Action {
        let Some(track) = self.selected_track_for_action() else {
            self.set_toast("请先选中一首歌曲", false);
            return Action::None;
        };
        if self.custom_playlists().is_empty() {
            self.set_toast("暂无本地歌单，按 N 可随时新建歌单", false);
            return Action::LoadPlaylists;
        }
        self.add_to_playlist_modal = Some(AddToPlaylistModalState {
            track,
            selected: 0,
            mode: PlaylistPickerMode::AddSelected,
        });
        Action::None
    }

    fn open_add_playing_to_playlist_modal(&mut self) -> Action {
        let Some(track) = self.playback.current_track.clone() else {
            self.set_toast("当前没有正在播放的歌曲", false);
            return Action::None;
        };
        if self.custom_playlists().is_empty() {
            self.set_toast("暂无本地歌单，按 N 可随时新建歌单", false);
            return Action::LoadPlaylists;
        }
        self.add_to_playlist_modal = Some(AddToPlaylistModalState {
            track,
            selected: 0,
            mode: PlaylistPickerMode::AddPlaying,
        });
        Action::None
    }

    fn open_move_track_modal(&mut self) -> Action {
        if self.view != View::Library || self.library_tab != LibraryTab::Playlists {
            return Action::None;
        }
        let Some(pl) = &self.playlist_active else {
            return Action::None;
        };
        let Some(track) = self
            .playlist_tracks
            .get(self.playlist_track_selected)
            .cloned()
        else {
            self.set_toast("请先选中一首歌曲", false);
            return Action::None;
        };
        let from_id = pl.id;
        let has_other_target = self
            .playlists
            .iter()
            .any(|p| !p.is_builtin_liked && p.id != from_id);
        if !has_other_target {
            self.set_toast("需要至少 2 个本地歌单才能移动，按 N 可新建歌单", false);
            return Action::None;
        }
        self.add_to_playlist_modal = Some(AddToPlaylistModalState {
            track,
            selected: 0,
            mode: PlaylistPickerMode::MoveFrom(from_id),
        });
        Action::None
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }

        // Ctrl+C always detaches cleanly.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            return Action::Detach;
        }

        // Modal & text-input focus guards: suppress all global single-key shortcuts.
        if self.sms_modal.is_some() {
            return self.handle_sms_modal_key(key);
        }
        if self.new_playlist_modal.is_some() {
            return self.handle_new_playlist_modal_key(key);
        }
        if self.rename_playlist_modal.is_some() {
            return self.handle_rename_playlist_modal_key(key);
        }
        if self.add_to_playlist_modal.is_some() {
            return self.handle_add_to_playlist_modal_key(key);
        }
        if self.search_focused {
            return self.handle_search_input_key(key);
        }
        if self.editing_terminal_cmd {
            return self.handle_terminal_cmd_input_key(key);
        }
        if self.qr_modal.is_some() {
            return self.handle_qr_modal_key(key);
        }

        if self.help_open {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
                self.help_open = false;
            }
            return Action::None;
        }

        if self.queue_modal_open {
            return self.handle_queue_modal_key(key);
        }

        if self.fullscreen_visualizer {
            return self.handle_fullscreen_key(key);
        }

        if self.lyrics_view_open {
            return self.handle_lyrics_key(key);
        }

        match key.code {
            KeyCode::Char('q') => Action::Detach,
            KeyCode::Char('Q') => Action::QuitDaemon,
            KeyCode::Char('?') => {
                self.help_open = true;
                Action::None
            }
            KeyCode::Char('/') => {
                let _ = self.switch_view(View::Search);
                self.search_focused = true;
                self.search_cursor = self.search_query.chars().count();
                Action::None
            }
            KeyCode::Char('1') => self.switch_view(View::Discover),
            KeyCode::Char('2') => self.switch_view(View::Search),
            KeyCode::Char('3') => self.switch_view(View::Library),
            KeyCode::Char('4') => self.switch_view(View::Settings),
            KeyCode::Char('5') => self.switch_view(View::Account),
            KeyCode::Char('o') => {
                self.queue_modal_open = !self.queue_modal_open;
                clamp_selection(&mut self.queue_selected, self.queue.len());
                Action::None
            }
            KeyCode::Tab => self.switch_view(self.view.next()),
            KeyCode::BackTab => self.switch_view(self.view.prev()),
            KeyCode::Esc => {
                match self.view {
                    View::Pages => {
                        self.view = self.pages_return_view;
                    }
                    View::Lyrics => {
                        if self.lyrics_cursor.is_some() {
                            self.lyrics_cursor = None;
                        } else {
                            let back = if self.prev_view == View::Lyrics {
                                View::Discover
                            } else {
                                self.prev_view
                            };
                            return self.switch_view(back);
                        }
                    }
                    View::Account => {
                        let back = if self.prev_view == View::Account {
                            View::Discover
                        } else {
                            self.prev_view
                        };
                        return self.switch_view(back);
                    }
                    View::Search
                        if self.search_tab == SearchTab::Playlist
                            && self.search_active_collection.is_some() =>
                    {
                        self.search_active_collection = None;
                        self.search_collection_track_selected = 0;
                    }
                    View::Library
                        if self.library_tab == LibraryTab::Favorites
                            && self.fav_active_folder.is_some() =>
                    {
                        self.fav_active_folder = None;
                        self.fav_items.clear();
                        self.fav_item_selected = 0;
                        self.fav_page = 1;
                        self.fav_has_more = false;
                        self.fav_loading = false;
                    }
                    View::Library
                        if self.library_tab == LibraryTab::Playlists
                            && self.playlist_active.is_some() =>
                    {
                        self.playlist_active = None;
                        self.playlist_tracks.clear();
                        self.playlist_track_selected = 0;
                        self.playlists_loading = false;
                    }
                    View::Library
                        if self.library_tab == LibraryTab::Collections
                            && self.saved_collection_active.is_some() =>
                    {
                        self.saved_collection_active = None;
                        self.saved_collection_track_selected = 0;
                    }
                    _ => {}
                }
                Action::None
            }
            KeyCode::Char('l') => {
                if self.view == View::Lyrics {
                    let back = if self.prev_view == View::Lyrics {
                        View::Discover
                    } else {
                        self.prev_view
                    };
                    self.switch_view(back)
                } else {
                    self.switch_view(View::Lyrics)
                }
            }
            KeyCode::Char('v') | KeyCode::Char('V') => self.cycle_deck_style_and_persist(),
            KeyCode::Char('c') => self.cycle_theme_and_persist(),
            KeyCode::Char('u') => self.open_qr_modal(),
            KeyCode::Char('s') => self.cycle_play_mode(),
            KeyCode::Char('S') | KeyCode::Char('g') if self.view == View::Account => {
                self.open_sms_modal();
                Action::None
            }
            KeyCode::Char('a') if self.view == View::Account => {
                self.cycle_avatar_style_and_persist()
            }
            KeyCode::Char('f') => self.toggle_like_selected(),
            KeyCode::Char('F') => self.toggle_save_collection_selected(),
            KeyCode::Char('R') => self.start_roam_selected(),
            KeyCode::Char('b') => self.open_add_selected_to_playlist_modal(),
            KeyCode::Char('B') => self.open_add_playing_to_playlist_modal(),
            KeyCode::Char('E') => self.open_rename_playlist_modal(),
            KeyCode::Char('M') => self.open_move_track_modal(),
            KeyCode::Char('t') if self.view == View::Lyrics => {
                self.config.show_lyric_translation = !self.config.show_lyric_translation;
                let msg = if self.config.show_lyric_translation {
                    "已开启歌词翻译行"
                } else {
                    "已关闭歌词翻译行"
                };
                self.set_toast(msg, false);
                Action::UpdateConfig(self.config.clone())
            }
            KeyCode::Char('t') if self.view == View::Discover => self.toggle_discover_tab(),
            KeyCode::Char('i') | KeyCode::Char('I')
                if self.view == View::Library && self.library_tab == LibraryTab::Favorites =>
            {
                self.import_favorites_action()
            }
            KeyCode::Char(' ') => Action::PlayPause,
            KeyCode::Char('n') => Action::Next,
            KeyCode::Char('p') => Action::Previous,
            KeyCode::Char('P') => self.open_multip_for_selected(),
            KeyCode::Char('m') => self.toggle_mute(),
            KeyCode::Char(']') => match self.view {
                View::Lyrics => self.adjust_lyric_offset(LYRIC_OFFSET_STEP_MS),
                View::Discover => {
                    self.discover_tab = self.discover_tab.next();
                    self.auto_load_for_view(View::Discover)
                }
                View::Search => self.switch_search_tab(self.search_tab.next()),
                View::Library => self.switch_library_tab(self.library_tab.next()),
                View::Account => {
                    self.ranking_tab = self.ranking_tab.toggle();
                    self.ranking_selected = 0;
                    Action::None
                }
                _ => Action::None,
            },
            KeyCode::Char('[') => match self.view {
                View::Lyrics => self.adjust_lyric_offset(-LYRIC_OFFSET_STEP_MS),
                View::Discover => {
                    self.discover_tab = self.discover_tab.prev();
                    self.auto_load_for_view(View::Discover)
                }
                View::Search => self.switch_search_tab(self.search_tab.prev()),
                View::Library => self.switch_library_tab(self.library_tab.prev()),
                View::Account => {
                    self.ranking_tab = self.ranking_tab.toggle();
                    self.ranking_selected = 0;
                    Action::None
                }
                _ => Action::None,
            },
            KeyCode::PageDown => self.paginate_next(),
            KeyCode::PageUp => self.paginate_prev(),
            KeyCode::Char('>') => {
                if self.is_paginated_view() {
                    self.paginate_next()
                } else {
                    Action::Next
                }
            }
            KeyCode::Char('<') => {
                if self.is_paginated_view() {
                    self.paginate_prev()
                } else {
                    Action::Previous
                }
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                let next_vol = (self.playback.volume + 0.05).clamp(0.0, 1.0);
                self.playback.volume = next_vol;
                Action::SetVolume(next_vol)
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                let next_vol = (self.playback.volume - 0.05).clamp(0.0, 1.0);
                self.playback.volume = next_vol;
                Action::SetVolume(next_vol)
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.move_selection(1);
                Action::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.move_selection(-1);
                Action::None
            }
            KeyCode::Char('h') | KeyCode::Left => {
                if self.view == View::Settings {
                    self.adjust_selected_setting(-1)
                } else {
                    Action::Seek(self.playback.position_ms.saturating_sub(5_000))
                }
            }
            KeyCode::Right => {
                if self.view == View::Settings {
                    self.adjust_selected_setting(1)
                } else {
                    let target = self.playback.position_ms.saturating_add(5_000);
                    let clamped = if self.playback.duration_ms > 0 {
                        target.min(self.playback.duration_ms)
                    } else {
                        target
                    };
                    Action::Seek(clamped)
                }
            }
            KeyCode::Enter => self.activate_selected(),
            KeyCode::Char('a') => self.enqueue_selected(),
            KeyCode::Char('A') => self.enqueue_all_current(),
            KeyCode::Char('d') | KeyCode::Delete => self.delete_selected(),
            KeyCode::Char('J') => self.move_queue_selected(1),
            KeyCode::Char('K') => self.move_queue_selected(-1),
            KeyCode::Char('N') => {
                self.open_new_playlist_modal();
                Action::None
            }
            KeyCode::Char('C') => {
                if self.view == View::Queue && !self.queue.is_empty() {
                    Action::ClearQueue
                } else if self.view == View::Library
                    && self.library_tab == LibraryTab::Playlists
                    && self.playlist_active.is_none()
                {
                    self.open_new_playlist_modal();
                    Action::None
                } else {
                    Action::None
                }
            }
            KeyCode::Char('r') => self.refresh_current_view(),
            KeyCode::Char('L') => {
                if self.view == View::Account && self.auth_status.logged_in {
                    Action::Logout
                } else {
                    Action::None
                }
            }
            _ => Action::None,
        }
    }

    fn handle_search_input_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.search_focused = false;
                Action::None
            }
            KeyCode::Enter => {
                self.search_focused = false;
                if self.search_query.trim().is_empty() {
                    Action::None
                } else {
                    self.search_page = 1;
                    self.begin_search(1)
                }
            }
            KeyCode::Backspace => {
                delete_char_before(&mut self.search_query, &mut self.search_cursor);
                Action::None
            }
            KeyCode::Delete => {
                delete_char_at(&mut self.search_query, self.search_cursor);
                Action::None
            }
            KeyCode::Left => {
                self.search_cursor = self.search_cursor.saturating_sub(1);
                Action::None
            }
            KeyCode::Right => {
                let len = self.search_query.chars().count();
                self.search_cursor = (self.search_cursor + 1).min(len);
                Action::None
            }
            KeyCode::Home => {
                self.search_cursor = 0;
                Action::None
            }
            KeyCode::End => {
                self.search_cursor = self.search_query.chars().count();
                Action::None
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                insert_char_at(&mut self.search_query, &mut self.search_cursor, ch);
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_terminal_cmd_input_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.editing_terminal_cmd = false;
                Action::None
            }
            KeyCode::Enter => {
                self.editing_terminal_cmd = false;
                let parts: Vec<String> = self
                    .terminal_cmd_input
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                if parts.is_empty() {
                    self.set_toast("终端启动命令不能为空", true);
                    return Action::None;
                }
                self.config.terminal_cmd = parts;
                self.set_toast("终端启动命令已保存", false);
                Action::UpdateConfig(self.config.clone())
            }
            KeyCode::Backspace => {
                delete_char_before(&mut self.terminal_cmd_input, &mut self.terminal_cmd_cursor);
                Action::None
            }
            KeyCode::Delete => {
                delete_char_at(&mut self.terminal_cmd_input, self.terminal_cmd_cursor);
                Action::None
            }
            KeyCode::Left => {
                self.terminal_cmd_cursor = self.terminal_cmd_cursor.saturating_sub(1);
                Action::None
            }
            KeyCode::Right => {
                let len = self.terminal_cmd_input.chars().count();
                self.terminal_cmd_cursor = (self.terminal_cmd_cursor + 1).min(len);
                Action::None
            }
            KeyCode::Home => {
                self.terminal_cmd_cursor = 0;
                Action::None
            }
            KeyCode::End => {
                self.terminal_cmd_cursor = self.terminal_cmd_input.chars().count();
                Action::None
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                insert_char_at(
                    &mut self.terminal_cmd_input,
                    &mut self.terminal_cmd_cursor,
                    ch,
                );
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_qr_modal_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.qr_modal = None;
                self.qr_request_id = self.qr_request_id.wrapping_add(1);
                Action::None
            }
            KeyCode::Char('r') => self.open_qr_modal(),
            KeyCode::Char('s') | KeyCode::Char('S') => {
                self.open_sms_modal();
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_sms_modal_key(&mut self, key: KeyEvent) -> Action {
        if key.code == KeyCode::Esc {
            self.sms_modal = None;
            self.sms_request_id = self.sms_request_id.wrapping_add(1);
            return Action::None;
        }
        let Some(modal) = self.sms_modal.as_mut() else {
            return Action::None;
        };
        if modal.submitting {
            return Action::None;
        }
        let (buf, cursor, is_code) = match modal.step {
            SmsStep::InputPhone => (&mut modal.phone, &mut modal.phone_cursor, false),
            SmsStep::InputCode => (&mut modal.code, &mut modal.code_cursor, true),
        };
        match key.code {
            KeyCode::Backspace => {
                delete_char_before(buf, cursor);
                Action::None
            }
            KeyCode::Delete => {
                delete_char_at(buf, *cursor);
                Action::None
            }
            KeyCode::Left => {
                *cursor = cursor.saturating_sub(1);
                Action::None
            }
            KeyCode::Right => {
                let len = buf.chars().count();
                *cursor = (*cursor + 1).min(len);
                Action::None
            }
            KeyCode::Home => {
                *cursor = 0;
                Action::None
            }
            KeyCode::End => {
                *cursor = buf.chars().count();
                Action::None
            }
            KeyCode::Char(ch)
                if !key.modifiers.contains(KeyModifiers::CONTROL) && ch.is_ascii_digit() =>
            {
                if !is_code || buf.chars().count() < 6 {
                    insert_char_at(buf, cursor, ch);
                }
                Action::None
            }
            KeyCode::Enter => {
                if !is_code {
                    let phone = modal.phone.trim().to_string();
                    if phone.is_empty() {
                        modal.error = Some("手机号不能为空".into());
                        return Action::None;
                    }
                    let country_cid = modal.country_cid.clone();
                    modal.submitting = true;
                    modal.error = None;
                    modal.status_message = Some("已在浏览器打开人机验证，请完成滑块验证...".into());
                    self.sms_request_id = self.sms_request_id.wrapping_add(1);
                    Action::StartSmsLogin { country_cid, phone }
                } else {
                    let code = modal.code.trim().to_string();
                    if code.is_empty() {
                        modal.error = Some("短信验证码不能为空".into());
                        return Action::None;
                    }
                    let Some(captcha_key) = modal.captcha_key.clone() else {
                        modal.error = Some("缺少验证凭据，请重新发送验证码".into());
                        modal.step = SmsStep::InputPhone;
                        return Action::None;
                    };
                    let country_cid = modal.country_cid.clone();
                    let phone = modal.phone.trim().to_string();
                    modal.submitting = true;
                    modal.error = None;
                    modal.status_message = Some("正在校验短信验证码...".into());
                    self.sms_request_id = self.sms_request_id.wrapping_add(1);
                    Action::SubmitSmsCode {
                        country_cid,
                        phone,
                        code,
                        captcha_key,
                    }
                }
            }
            _ => Action::None,
        }
    }

    fn handle_new_playlist_modal_key(&mut self, key: KeyEvent) -> Action {
        if key.code == KeyCode::Esc {
            self.new_playlist_modal = None;
            return Action::None;
        }
        let Some(modal) = self.new_playlist_modal.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Enter => {
                let name = modal.name.trim().to_string();
                if name.is_empty() {
                    modal.error = Some("歌单名称不能为空".into());
                    return Action::None;
                }
                self.new_playlist_modal = None;
                Action::CreatePlaylist(name)
            }
            KeyCode::Backspace => {
                delete_char_before(&mut modal.name, &mut modal.cursor);
                modal.error = None;
                Action::None
            }
            KeyCode::Delete => {
                delete_char_at(&mut modal.name, modal.cursor);
                modal.error = None;
                Action::None
            }
            KeyCode::Left => {
                modal.cursor = modal.cursor.saturating_sub(1);
                Action::None
            }
            KeyCode::Right => {
                let len = modal.name.chars().count();
                modal.cursor = (modal.cursor + 1).min(len);
                Action::None
            }
            KeyCode::Home => {
                modal.cursor = 0;
                Action::None
            }
            KeyCode::End => {
                modal.cursor = modal.name.chars().count();
                Action::None
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                insert_char_at(&mut modal.name, &mut modal.cursor, ch);
                modal.error = None;
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_rename_playlist_modal_key(&mut self, key: KeyEvent) -> Action {
        if key.code == KeyCode::Esc {
            self.rename_playlist_modal = None;
            return Action::None;
        }
        let Some(modal) = self.rename_playlist_modal.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Enter => {
                let name = modal.name.trim().to_string();
                if name.is_empty() {
                    modal.error = Some("歌单名称不能为空".into());
                    return Action::None;
                }
                let playlist_id = modal.playlist_id;
                self.rename_playlist_modal = None;
                Action::RenamePlaylist { playlist_id, name }
            }
            KeyCode::Backspace => {
                delete_char_before(&mut modal.name, &mut modal.cursor);
                modal.error = None;
                Action::None
            }
            KeyCode::Delete => {
                delete_char_at(&mut modal.name, modal.cursor);
                modal.error = None;
                Action::None
            }
            KeyCode::Left => {
                modal.cursor = modal.cursor.saturating_sub(1);
                Action::None
            }
            KeyCode::Right => {
                let len = modal.name.chars().count();
                modal.cursor = (modal.cursor + 1).min(len);
                Action::None
            }
            KeyCode::Home => {
                modal.cursor = 0;
                Action::None
            }
            KeyCode::End => {
                modal.cursor = modal.name.chars().count();
                Action::None
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                insert_char_at(&mut modal.name, &mut modal.cursor, ch);
                modal.error = None;
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_queue_modal_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc | KeyCode::Char('o') => {
                self.queue_modal_open = false;
                Action::None
            }
            KeyCode::Char('j') | KeyCode::Down => {
                step_index(&mut self.queue_selected, self.queue.len(), 1);
                Action::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                step_index(&mut self.queue_selected, self.queue.len(), -1);
                Action::None
            }
            KeyCode::Enter => self
                .queue
                .get(self.queue_selected)
                .cloned()
                .map(Action::PlayTrack)
                .unwrap_or(Action::None),
            KeyCode::Char('d') | KeyCode::Delete => {
                if self.queue.is_empty() {
                    Action::None
                } else {
                    Action::RemoveFromQueue(self.queue_selected)
                }
            }
            KeyCode::Char('J') => self.move_queue_item_in_list(1),
            KeyCode::Char('K') => self.move_queue_item_in_list(-1),
            KeyCode::Char('C') => {
                if self.queue.is_empty() {
                    Action::None
                } else {
                    Action::ClearQueue
                }
            }
            KeyCode::Char('s') => self.cycle_play_mode(),
            KeyCode::Char(' ') => Action::PlayPause,
            KeyCode::Char('n') => Action::Next,
            KeyCode::Char('p') => Action::Previous,
            _ => Action::None,
        }
    }

    fn move_queue_item_in_list(&mut self, delta: isize) -> Action {
        if self.queue.len() < 2 {
            return Action::None;
        }
        let from = self.queue_selected;
        let to = if delta < 0 {
            if from == 0 {
                return Action::None;
            }
            from - 1
        } else {
            if from + 1 >= self.queue.len() {
                return Action::None;
            }
            from + 1
        };
        self.queue_selected = to;
        Action::MoveQueueItem { from, to }
    }

    fn handle_add_to_playlist_modal_key(&mut self, key: KeyEvent) -> Action {
        if key.code == KeyCode::Esc {
            self.add_to_playlist_modal = None;
            return Action::None;
        }
        let targets: Vec<Playlist> = self.picker_playlists().into_iter().cloned().collect();
        let len = targets.len();
        let Some(modal) = self.add_to_playlist_modal.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                step_index(&mut modal.selected, len, 1);
                Action::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                step_index(&mut modal.selected, len, -1);
                Action::None
            }
            KeyCode::Enter => {
                let Some(pl) = targets.get(modal.selected).cloned() else {
                    self.add_to_playlist_modal = None;
                    return Action::None;
                };
                let track = modal.track.clone();
                let mode = modal.mode;
                self.add_to_playlist_modal = None;
                match mode {
                    PlaylistPickerMode::AddSelected | PlaylistPickerMode::AddPlaying => {
                        Action::AddToPlaylist {
                            playlist_id: pl.id,
                            playlist_name: pl.name,
                            track,
                        }
                    }
                    PlaylistPickerMode::MoveFrom(from_playlist_id) => {
                        Action::MoveTrackToPlaylist {
                            from_playlist_id,
                            to_playlist_id: pl.id,
                            to_playlist_name: pl.name,
                            track,
                        }
                    }
                }
            }
            _ => Action::None,
        }
    }

    fn handle_lyrics_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc | KeyCode::Char('l') => {
                self.lyrics_view_open = false;
                Action::None
            }
            KeyCode::Char('?') => {
                self.help_open = true;
                Action::None
            }
            KeyCode::Char('t') => {
                self.config.show_lyric_translation = !self.config.show_lyric_translation;
                let msg = if self.config.show_lyric_translation {
                    "已开启歌词翻译行"
                } else {
                    "已关闭歌词翻译行"
                };
                self.set_toast(msg, false);
                Action::UpdateConfig(self.config.clone())
            }
            KeyCode::Char('[') => self.adjust_lyric_offset(-LYRIC_OFFSET_STEP_MS),
            KeyCode::Char(']') => self.adjust_lyric_offset(LYRIC_OFFSET_STEP_MS),
            KeyCode::Char('v') | KeyCode::Char('V') => self.cycle_deck_style_and_persist(),
            KeyCode::Char('c') => self.cycle_theme_and_persist(),
            KeyCode::Char(' ') => Action::PlayPause,
            KeyCode::Char('n') | KeyCode::Char('>') => Action::Next,
            KeyCode::Char('p') | KeyCode::Char('N') | KeyCode::Char('<') => Action::Previous,
            KeyCode::Char('m') => self.toggle_mute(),
            KeyCode::Char('s') => self.cycle_play_mode(),
            KeyCode::Left => Action::Seek(self.playback.position_ms.saturating_sub(5_000)),
            KeyCode::Right => {
                let target = self.playback.position_ms.saturating_add(5_000);
                let clamped = if self.playback.duration_ms > 0 {
                    target.min(self.playback.duration_ms)
                } else {
                    target
                };
                Action::Seek(clamped)
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                let next_vol = (self.playback.volume + 0.05).clamp(0.0, 1.0);
                self.playback.volume = next_vol;
                Action::SetVolume(next_vol)
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                let next_vol = (self.playback.volume - 0.05).clamp(0.0, 1.0);
                self.playback.volume = next_vol;
                Action::SetVolume(next_vol)
            }
            KeyCode::Char('f') => {
                if let Some(track) = self.playback.current_track.clone() {
                    Action::ToggleLike(track)
                } else {
                    self.set_toast("当前无播放曲目", false);
                    Action::None
                }
            }
            KeyCode::Char('q') => Action::Detach,
            KeyCode::Char('Q') => Action::QuitDaemon,
            _ => Action::None,
        }
    }

    fn adjust_lyric_offset(&mut self, delta_ms: i64) -> Action {
        if self.playback.current_track.is_none() {
            self.set_toast("当前无播放曲目，无法调整歌词偏移", false);
            return Action::None;
        }
        let next_offset = self
            .lyrics
            .as_ref()
            .map(|d| d.offset_ms)
            .unwrap_or(0)
            .saturating_add(delta_ms);
        if let Some(doc) = self.lyrics.as_mut() {
            doc.offset_ms = next_offset;
        }
        self.set_toast(format!("歌词偏移：{}", format_offset_ms(next_offset)), false);
        Action::SetLyricOffset(next_offset)
    }

    fn handle_fullscreen_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc | KeyCode::Char('v') => {
                self.fullscreen_visualizer = false;
                Action::None
            }
            KeyCode::Char('V') => {
                let mode = self.visualizer.cycle_mode();
                self.set_toast(format!("频谱模式：{}", visualizer_mode_label(mode)), false);
                Action::None
            }
            KeyCode::Char('c') => self.cycle_theme_and_persist(),
            KeyCode::Char(' ') => Action::PlayPause,
            KeyCode::Char('n') | KeyCode::Char('>') => Action::Next,
            KeyCode::Char('p') | KeyCode::Char('N') | KeyCode::Char('<') => Action::Previous,
            KeyCode::Char('m') => self.toggle_mute(),
            KeyCode::Char('s') => self.cycle_play_mode(),
            KeyCode::Char('q') => Action::Detach,
            KeyCode::Char('Q') => Action::QuitDaemon,
            _ => Action::None,
        }
    }

    pub fn cycle_deck_style_and_persist(&mut self) -> Action {
        let next = self.deck_style.next();
        self.set_deck_style_and_persist(next)
    }

    pub fn set_deck_style_and_persist(&mut self, style: DeckStyle) -> Action {
        self.deck_style = style;
        self.config.deck_style = style;
        self.set_toast(format!("已切换像素唱机：{}", style.label()), false);
        Action::UpdateConfig(self.config.clone())
    }

    fn cycle_theme_and_persist(&mut self) -> Action {
        let next = next_theme(self.config.theme);
        self.config.theme = next;
        self.visualizer.set_palette(next);
        self.set_toast(format!("已切换主题：{}", theme_label(next)), false);
        Action::UpdateConfig(self.config.clone())
    }

    fn is_paginated_view(&self) -> bool {
        (self.view == View::Discover && self.discover_tab == DiscoverTab::RegionRcmd)
            || (self.view == View::Search && !self.search_query.trim().is_empty())
            || (self.view == View::Library
                && self.library_tab == LibraryTab::Favorites
                && self.fav_active_folder.is_some())
    }

    fn paginate_next(&mut self) -> Action {
        if self.view == View::Discover && self.discover_tab == DiscoverTab::RegionRcmd {
            let next_page = self.region_page.saturating_add(1);
            self.region_loading = true;
            Action::LoadRegionRcmd { page: next_page }
        } else if self.view == View::Search && !self.search_query.trim().is_empty() {
            let next_page = self.search_page.saturating_add(1);
            self.begin_search(next_page)
        } else if self.view == View::Library
            && self.library_tab == LibraryTab::Favorites
            && self.fav_active_folder.is_some()
        {
            if self.fav_has_more {
                let folder = self.fav_active_folder.clone().unwrap();
                let next_page = self.fav_page.saturating_add(1);
                self.fav_loading = true;
                Action::LoadFavItems {
                    folder,
                    page: next_page,
                }
            } else {
                self.set_toast("已经是最后一页了", false);
                Action::None
            }
        } else {
            Action::None
        }
    }

    fn paginate_prev(&mut self) -> Action {
        if self.view == View::Discover && self.discover_tab == DiscoverTab::RegionRcmd {
            if self.region_page > 1 {
                let prev_page = self.region_page - 1;
                self.region_loading = true;
                Action::LoadRegionRcmd { page: prev_page }
            } else {
                Action::None
            }
        } else if self.view == View::Search && !self.search_query.trim().is_empty() {
            if self.search_page > 1 {
                let prev_page = self.search_page - 1;
                self.begin_search(prev_page)
            } else {
                Action::None
            }
        } else if self.view == View::Library
            && self.library_tab == LibraryTab::Favorites
            && self.fav_active_folder.is_some()
        {
            if self.fav_page > 1 {
                let folder = self.fav_active_folder.clone().unwrap();
                let prev_page = self.fav_page - 1;
                self.fav_loading = true;
                Action::LoadFavItems {
                    folder,
                    page: prev_page,
                }
            } else {
                Action::None
            }
        } else {
            Action::None
        }
    }

    fn begin_search(&mut self, page: u32) -> Action {
        let raw = self.search_query.trim().to_string();
        self.search_page = page.max(1);
        self.record_recent_search(&raw);
        if self.search_tab == SearchTab::Local {
            self.search_loading = false;
            self.search_local_selected = 0;
            return Action::LoadLocalSearchIndex;
        }
        self.search_request_id = self.search_request_id.wrapping_add(1);
        self.search_loading = true;
        if self.search_tab == SearchTab::Playlist {
            self.search_active_collection = None;
            self.search_collection_track_selected = 0;
            Action::SearchCollections {
                keyword: raw,
                page: self.search_page,
            }
        } else {
            Action::Search {
                keyword: raw,
                page: self.search_page,
            }
        }
    }

    fn move_selection(&mut self, delta: isize) {
        match self.view {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext => {
                    if self.home_showing_queue() {
                        step_index(&mut self.queue_selected, self.queue.len(), delta);
                    } else {
                        step_index(&mut self.toplist_selected, self.toplist_tracks.len(), delta);
                    }
                }
                DiscoverTab::Toplist => {
                    step_index(&mut self.toplist_selected, self.toplist_tracks.len(), delta);
                }
                DiscoverTab::RegionRcmd => {
                    step_index(&mut self.region_selected, self.region_tracks.len(), delta);
                }
            },
            View::Search => {
                if self.search_tab == SearchTab::Local {
                    let len = self.local_search_matches().len();
                    step_index(&mut self.search_local_selected, len, delta);
                } else if self.search_tab == SearchTab::Playlist {
                    if let Some(col) = &self.search_active_collection {
                        step_index(
                            &mut self.search_collection_track_selected,
                            col.tracks.len(),
                            delta,
                        );
                    } else {
                        step_index(
                            &mut self.search_collection_selected,
                            self.search_collections.len(),
                            delta,
                        );
                    }
                } else if self.search_showing_hot_tracks() {
                    step_index(
                        &mut self.search_empty_selected,
                        self.toplist_tracks.len(),
                        delta,
                    );
                } else {
                    step_index(&mut self.search_selected, self.search_results.len(), delta);
                }
            }
            View::Queue => {
                step_index(&mut self.queue_selected, self.queue.len(), delta);
            }
            View::Pages => {
                step_index(&mut self.multip_selected, self.multip_pages.len(), delta);
            }
            View::Library => match self.library_tab {
                LibraryTab::Liked => {
                    step_index(&mut self.liked_selected, self.liked_tracks.len(), delta);
                }
                LibraryTab::Favorites => {
                    if self.fav_active_folder.is_some() {
                        step_index(&mut self.fav_item_selected, self.fav_items.len(), delta);
                    } else {
                        step_index(&mut self.fav_folder_selected, self.fav_folders.len(), delta);
                    }
                }
                LibraryTab::Playlists => {
                    if self.playlist_active.is_some() {
                        step_index(
                            &mut self.playlist_track_selected,
                            self.playlist_tracks.len(),
                            delta,
                        );
                    } else {
                        let len = self.custom_playlists().len();
                        step_index(&mut self.playlist_selected, len, delta);
                    }
                }
                LibraryTab::History => {
                    step_index(&mut self.history_selected, self.history_tracks.len(), delta);
                }
                LibraryTab::Collections => {
                    if let Some(col) = &self.saved_collection_active {
                        step_index(
                            &mut self.saved_collection_track_selected,
                            col.tracks.len(),
                            delta,
                        );
                    } else {
                        step_index(
                            &mut self.saved_collection_selected,
                            self.saved_collections.len(),
                            delta,
                        );
                    }
                }
            },
            View::Settings => {
                step_index(&mut self.settings_selected, SettingsField::ALL.len(), delta);
            }
            View::Lyrics => {
                if let Some(doc) = self.lyrics.as_ref().filter(|d| !d.lines.is_empty()) {
                    let base = self
                        .lyrics_cursor
                        .or_else(|| {
                            active_lyric_index(
                                &doc.lines,
                                self.playback.position_ms,
                                doc.offset_ms,
                            )
                        })
                        .unwrap_or(0);
                    let max_idx = doc.lines.len().saturating_sub(1) as isize;
                    let next = (base as isize + delta).clamp(0, max_idx) as usize;
                    self.lyrics_cursor = Some(next);
                }
            }
            View::Account => {
                let len = self.active_ranking_entries().len();
                step_index(&mut self.ranking_selected, len, delta);
            }
        }
    }

    pub fn selected_track_for_action(&self) -> Option<Track> {
        match self.view {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext => {
                    if self.home_showing_queue() {
                        self.queue.get(self.queue_selected).cloned()
                    } else {
                        self.toplist_tracks.get(self.toplist_selected).cloned()
                    }
                }
                DiscoverTab::Toplist => self.toplist_tracks.get(self.toplist_selected).cloned(),
                DiscoverTab::RegionRcmd => self.region_tracks.get(self.region_selected).cloned(),
            },
            View::Search => {
                if self.search_tab == SearchTab::Local {
                    self.local_search_matches()
                        .get(self.search_local_selected)
                        .map(|(t, _)| t.clone())
                } else if self.search_tab == SearchTab::Playlist {
                    if let Some(col) = &self.search_active_collection {
                        col.tracks
                            .get(self.search_collection_track_selected)
                            .cloned()
                    } else {
                        self.search_collections
                            .get(self.search_collection_selected)
                            .and_then(|c| c.tracks.first().cloned())
                    }
                } else if self.search_showing_hot_tracks() {
                    self.toplist_tracks.get(self.search_empty_selected).cloned()
                } else {
                    self.search_results.get(self.search_selected).cloned()
                }
            }
            View::Queue => self.queue.get(self.queue_selected).cloned(),
            View::Pages => self
                .multip_track
                .as_ref()
                .zip(self.multip_pages.get(self.multip_selected))
                .map(|(base, page)| build_page_track(base, page))
                .or_else(|| self.playback.current_track.clone()),
            View::Library => match self.library_tab {
                LibraryTab::Liked => self.liked_tracks.get(self.liked_selected).cloned(),
                LibraryTab::Favorites => {
                    if self.fav_active_folder.is_some() {
                        self.fav_items.get(self.fav_item_selected).cloned()
                    } else {
                        self.playback.current_track.clone()
                    }
                }
                LibraryTab::Playlists => {
                    if self.playlist_active.is_some() {
                        self.playlist_tracks
                            .get(self.playlist_track_selected)
                            .cloned()
                    } else {
                        self.playback.current_track.clone()
                    }
                }
                LibraryTab::History => self.history_tracks.get(self.history_selected).cloned(),
                LibraryTab::Collections => {
                    if let Some(col) = &self.saved_collection_active {
                        col.tracks
                            .get(self.saved_collection_track_selected)
                            .cloned()
                    } else {
                        self.saved_collections
                            .get(self.saved_collection_selected)
                            .and_then(|c| c.tracks.first().cloned())
                    }
                }
            },
            View::Account => self
                .active_ranking_entries()
                .get(self.ranking_selected)
                .map(|e| e.track.clone())
                .or_else(|| self.playback.current_track.clone()),
            View::Settings | View::Lyrics => self.playback.current_track.clone(),
        }
    }

    fn toggle_like_selected(&mut self) -> Action {
        if self.view == View::Search
            && self.search_tab == SearchTab::Playlist
            && self.search_active_collection.is_none()
        {
            return self.toggle_save_collection_selected();
        }
        let target = match self.view {
            View::Discover | View::Lyrics | View::Settings | View::Account => self
                .playback
                .current_track
                .clone()
                .or_else(|| self.selected_track_for_action()),
            View::Search | View::Queue | View::Library | View::Pages => self
                .selected_track_for_action()
                .or_else(|| self.playback.current_track.clone()),
        };
        if let Some(track) = target {
            Action::ToggleLike(track)
        } else {
            self.set_toast("请先播放或选中一首歌曲", false);
            Action::None
        }
    }

    fn toggle_save_collection_selected(&mut self) -> Action {
        let col = if self.view == View::Search && self.search_tab == SearchTab::Playlist {
            self.search_active_collection.clone().or_else(|| {
                self.search_collections
                    .get(self.search_collection_selected)
                    .cloned()
            })
        } else if self.view == View::Library && self.library_tab == LibraryTab::Collections {
            self.saved_collection_active.clone().or_else(|| {
                self.saved_collections
                    .get(self.saved_collection_selected)
                    .cloned()
            })
        } else {
            None
        };
        if let Some(col) = col {
            Action::ToggleSaveCollection(col)
        } else {
            self.set_toast("请在「歌单/合集」中选中一个合集再收藏", false);
            Action::None
        }
    }

    fn start_roam_selected(&mut self) -> Action {
        let bvid = self
            .selected_track_for_action()
            .or_else(|| self.playback.current_track.clone())
            .map(|t| t.id.bvid);
        if let Some(bvid) = bvid {
            self.set_toast("正在开启无限漫游...", false);
            Action::StartRoam(bvid)
        } else {
            self.set_toast("请先选中或播放一首歌曲再开启漫游", false);
            Action::None
        }
    }

    fn toggle_discover_tab(&mut self) -> Action {
        self.discover_tab = self.discover_tab.next();
        self.auto_load_for_view(View::Discover)
    }

    fn import_favorites_action(&mut self) -> Action {
        if !self.auth_status.logged_in {
            self.set_toast("请先按 u 登录哔哩哔哩以浏览收藏夹", true);
            return Action::None;
        }
        let folder = self
            .fav_active_folder
            .clone()
            .or_else(|| self.fav_folders.get(self.fav_folder_selected).cloned());
        if let Some(folder) = folder {
            self.set_toast(format!("正在转存收藏夹「{}」...", folder.title), false);
            Action::ImportFavFolder(folder)
        } else {
            Action::None
        }
    }

    fn delete_selected(&mut self) -> Action {
        match self.view {
            View::Queue if !self.queue.is_empty() => Action::RemoveFromQueue(self.queue_selected),
            View::Library => match self.library_tab {
                LibraryTab::Liked => {
                    if let Some(track) = self.liked_tracks.get(self.liked_selected).cloned() {
                        Action::RemoveFromPlaylist {
                            playlist_id: LIKED_PLAYLIST_ID,
                            bvid: track.id.bvid,
                            cid: track.id.cid,
                        }
                    } else {
                        Action::None
                    }
                }
                LibraryTab::Playlists => {
                    if let Some(pl) = &self.playlist_active {
                        if let Some(track) = self
                            .playlist_tracks
                            .get(self.playlist_track_selected)
                            .cloned()
                        {
                            Action::RemoveFromPlaylist {
                                playlist_id: pl.id,
                                bvid: track.id.bvid,
                                cid: track.id.cid,
                            }
                        } else {
                            Action::None
                        }
                    } else if let Some(pl) =
                        self.custom_playlists().get(self.playlist_selected).copied()
                    {
                        Action::DeletePlaylist(pl.id)
                    } else {
                        Action::None
                    }
                }
                LibraryTab::Collections => {
                    if self.saved_collection_active.is_none() {
                        if let Some(col) = self
                            .saved_collections
                            .get(self.saved_collection_selected)
                        {
                            Action::RemoveSavedCollection(col.id.clone())
                        } else {
                            Action::None
                        }
                    } else {
                        Action::None
                    }
                }
                LibraryTab::Favorites | LibraryTab::History => Action::None,
            },
            _ => Action::None,
        }
    }

    fn refresh_current_view(&mut self) -> Action {
        match self.view {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext | DiscoverTab::Toplist => {
                    self.toplist_loading = true;
                    Action::LoadToplist
                }
                DiscoverTab::RegionRcmd => {
                    self.region_loading = true;
                    Action::LoadRegionRcmd {
                        page: self.region_page.max(1),
                    }
                }
            },
            View::Search if !self.search_query.trim().is_empty() => {
                self.begin_search(self.search_page)
            }
            View::Pages => {
                if let Some(track) = &self.multip_track {
                    self.multip_loading = true;
                    Action::LoadVideoDetails(track.id.bvid.clone())
                } else {
                    Action::None
                }
            }
            View::Library => match self.library_tab {
                LibraryTab::Liked => {
                    self.liked_loading = true;
                    Action::LoadPlaylistTracks(LIKED_PLAYLIST_ID)
                }
                LibraryTab::Favorites => {
                    if !self.auth_status.logged_in {
                        self.set_toast("请先按 u 登录哔哩哔哩以浏览收藏夹", false);
                        return Action::None;
                    }
                    if let Some(folder) = self.fav_active_folder.clone() {
                        self.fav_loading = true;
                        Action::LoadFavItems {
                            folder,
                            page: self.fav_page.max(1),
                        }
                    } else {
                        self.fav_loading = true;
                        Action::LoadFavFolders
                    }
                }
                LibraryTab::Playlists => {
                    self.playlists_loading = true;
                    if let Some(pl) = &self.playlist_active {
                        Action::LoadPlaylistTracks(pl.id)
                    } else {
                        Action::LoadPlaylists
                    }
                }
                LibraryTab::History => {
                    self.history_loading = true;
                    Action::LoadHistory
                }
                LibraryTab::Collections => {
                    self.saved_collections_loading = true;
                    Action::LoadSavedCollections
                }
            },
            View::Account => {
                self.listening_stats_loading = true;
                Action::LoadListeningStats
            }
            _ => Action::None,
        }
    }

    fn activate_selected(&mut self) -> Action {
        match self.view {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext => {
                    if self.home_showing_queue() {
                        self.queue
                            .get(self.queue_selected)
                            .cloned()
                            .map(Action::PlayTrack)
                            .unwrap_or(Action::None)
                    } else if self.toplist_tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index = self.toplist_selected.min(self.toplist_tracks.len() - 1);
                        Action::PlayTracks {
                            tracks: self.toplist_tracks.clone(),
                            start_index,
                        }
                    }
                }
                DiscoverTab::Toplist => {
                    if self.toplist_tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index = self.toplist_selected.min(self.toplist_tracks.len() - 1);
                        Action::PlayTracks {
                            tracks: self.toplist_tracks.clone(),
                            start_index,
                        }
                    }
                }
                DiscoverTab::RegionRcmd => {
                    if self.region_tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index = self.region_selected.min(self.region_tracks.len() - 1);
                        Action::PlayTracks {
                            tracks: self.region_tracks.clone(),
                            start_index,
                        }
                    }
                }
            },
            View::Search => {
                if self.search_tab == SearchTab::Local {
                    let tracks: Vec<Track> = self
                        .local_search_matches()
                        .into_iter()
                        .map(|(t, _)| t)
                        .collect();
                    if tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index = self.search_local_selected.min(tracks.len() - 1);
                        Action::PlayTracks {
                            tracks,
                            start_index,
                        }
                    }
                } else if self.search_tab == SearchTab::Playlist {
                    if let Some(col) = &self.search_active_collection {
                        if col.tracks.is_empty() {
                            Action::None
                        } else {
                            Action::PlayTracks {
                                tracks: col.tracks.clone(),
                                start_index: self
                                    .search_collection_track_selected
                                    .min(col.tracks.len() - 1),
                            }
                        }
                    } else if let Some(col) =
                        self.search_collections.get(self.search_collection_selected).cloned()
                    {
                        self.search_active_collection = Some(col);
                        self.search_collection_track_selected = 0;
                        Action::None
                    } else {
                        Action::None
                    }
                } else if self.search_showing_hot_tracks() {
                    if self.toplist_tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index =
                            self.search_empty_selected.min(self.toplist_tracks.len() - 1);
                        Action::PlayTracks {
                            tracks: self.toplist_tracks.clone(),
                            start_index,
                        }
                    }
                } else if !self.search_results.is_empty() {
                    let start_index = self.search_selected.min(self.search_results.len() - 1);
                    Action::PlayTracks {
                        tracks: self.search_results.clone(),
                        start_index,
                    }
                } else {
                    Action::None
                }
            }
            View::Queue => {
                if let Some(track) = self.queue.get(self.queue_selected).cloned() {
                    Action::PlayTrack(track)
                } else {
                    Action::None
                }
            }
            View::Pages => {
                if let Some(base) = self.multip_track.as_ref() {
                    let tracks: Vec<Track> = self
                        .multip_pages
                        .iter()
                        .map(|p| build_page_track(base, p))
                        .collect();
                    if tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index = self.multip_selected.min(tracks.len() - 1);
                        Action::PlayTracks {
                            tracks,
                            start_index,
                        }
                    }
                } else {
                    Action::None
                }
            }
            View::Library => match self.library_tab {
                LibraryTab::Liked => {
                    if self.liked_tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index = self.liked_selected.min(self.liked_tracks.len() - 1);
                        Action::PlayTracks {
                            tracks: self.liked_tracks.clone(),
                            start_index,
                        }
                    }
                }
                LibraryTab::Favorites => {
                    if !self.auth_status.logged_in {
                        return self.open_qr_modal();
                    }
                    if self.fav_active_folder.is_some() {
                        if self.fav_items.is_empty() {
                            Action::None
                        } else {
                            let start_index = self.fav_item_selected.min(self.fav_items.len() - 1);
                            Action::PlayTracks {
                                tracks: self.fav_items.clone(),
                                start_index,
                            }
                        }
                    } else if let Some(folder) =
                        self.fav_folders.get(self.fav_folder_selected).cloned()
                    {
                        self.fav_active_folder = Some(folder.clone());
                        self.fav_items.clear();
                        self.fav_item_selected = 0;
                        self.fav_page = 1;
                        self.fav_has_more = false;
                        self.fav_loading = true;
                        Action::LoadFavItems { folder, page: 1 }
                    } else {
                        Action::None
                    }
                }
                LibraryTab::Playlists => {
                    if self.playlist_active.is_some() {
                        if self.playlist_tracks.is_empty() {
                            Action::None
                        } else {
                            let start_index = self
                                .playlist_track_selected
                                .min(self.playlist_tracks.len() - 1);
                            Action::PlayTracks {
                                tracks: self.playlist_tracks.clone(),
                                start_index,
                            }
                        }
                    } else if let Some(pl) =
                        self.custom_playlists().get(self.playlist_selected).copied().cloned()
                    {
                        let id = pl.id;
                        self.playlist_active = Some(pl);
                        self.playlist_tracks.clear();
                        self.playlist_track_selected = 0;
                        self.playlists_loading = true;
                        Action::LoadPlaylistTracks(id)
                    } else {
                        Action::None
                    }
                }
                LibraryTab::History => {
                    if self.history_tracks.is_empty() {
                        Action::None
                    } else {
                        let start_index = self.history_selected.min(self.history_tracks.len() - 1);
                        Action::PlayTracks {
                            tracks: self.history_tracks.clone(),
                            start_index,
                        }
                    }
                }
                LibraryTab::Collections => {
                    if let Some(col) = &self.saved_collection_active {
                        if col.tracks.is_empty() {
                            Action::None
                        } else {
                            let start_index = self
                                .saved_collection_track_selected
                                .min(col.tracks.len() - 1);
                            Action::PlayTracks {
                                tracks: col.tracks.clone(),
                                start_index,
                            }
                        }
                    } else if let Some(col) = self
                        .saved_collections
                        .get(self.saved_collection_selected)
                        .cloned()
                    {
                        self.saved_collection_active = Some(col);
                        self.saved_collection_track_selected = 0;
                        Action::None
                    } else {
                        Action::None
                    }
                }
            },
            View::Account => {
                let entries = self.active_ranking_entries();
                if !entries.is_empty() {
                    let tracks: Vec<Track> = entries.iter().map(|e| e.track.clone()).collect();
                    let start_index = self.ranking_selected.min(tracks.len() - 1);
                    Action::PlayTracks {
                        tracks,
                        start_index,
                    }
                } else if !self.auth_status.logged_in {
                    self.open_qr_modal()
                } else {
                    Action::None
                }
            }
            View::Settings => {
                if SettingsField::ALL.get(self.settings_selected)
                    == Some(&SettingsField::TerminalCmd)
                {
                    self.terminal_cmd_input = self.config.terminal_cmd.join(" ");
                    self.terminal_cmd_cursor = self.terminal_cmd_input.chars().count();
                    self.editing_terminal_cmd = true;
                    Action::None
                } else {
                    self.adjust_selected_setting(1)
                }
            }
            View::Lyrics => {
                if let (Some(idx), Some(doc)) = (self.lyrics_cursor, self.lyrics.as_ref()) {
                    if let Some(line) = doc.lines.get(idx) {
                        let target_ms = (line.time_ms as i64 - doc.offset_ms).max(0) as u64;
                        self.lyrics_cursor = None;
                        return Action::Seek(target_ms);
                    }
                }
                Action::None
            }
        }
    }

    fn enqueue_selected(&mut self) -> Action {
        match self.view {
            View::Queue | View::Account | View::Settings | View::Lyrics => Action::None,
            View::Search
                if self.search_tab == SearchTab::Playlist
                    && self.search_active_collection.is_none() =>
            {
                self.search_collections
                    .get(self.search_collection_selected)
                    .filter(|c| !c.tracks.is_empty())
                    .map(|c| Action::EnqueueMany(c.tracks.clone()))
                    .unwrap_or(Action::None)
            }
            View::Library
                if self.library_tab == LibraryTab::Favorites
                    && self.fav_active_folder.is_none() =>
            {
                Action::None
            }
            View::Library
                if self.library_tab == LibraryTab::Playlists
                    && self.playlist_active.is_none() =>
            {
                Action::None
            }
            _ => self
                .selected_track_for_action()
                .map(Action::Enqueue)
                .unwrap_or(Action::None),
        }
    }

    fn enqueue_all_current(&mut self) -> Action {
        if self.view == View::Search && self.search_tab == SearchTab::Playlist {
            if let Some(col) = &self.search_active_collection {
                return if col.tracks.is_empty() {
                    Action::None
                } else {
                    Action::PlayTracks {
                        tracks: col.tracks.clone(),
                        start_index: 0,
                    }
                };
            }
            return self
                .search_collections
                .get(self.search_collection_selected)
                .filter(|c| !c.tracks.is_empty())
                .map(|c| Action::PlayTracks {
                    tracks: c.tracks.clone(),
                    start_index: 0,
                })
                .unwrap_or(Action::None);
        }
        let tracks = match self.view {
            View::Pages => {
                let Some(base) = self.multip_track.as_ref() else {
                    return Action::None;
                };
                self.multip_pages
                    .iter()
                    .map(|p| build_page_track(base, p))
                    .collect()
            }
            View::Library => match self.library_tab {
                LibraryTab::Liked => self.liked_tracks.clone(),
                LibraryTab::Favorites if self.fav_active_folder.is_some() => {
                    self.fav_items.clone()
                }
                LibraryTab::Playlists if self.playlist_active.is_some() => {
                    self.playlist_tracks.clone()
                }
                LibraryTab::Collections => {
                    if let Some(col) = &self.saved_collection_active {
                        col.tracks.clone()
                    } else if let Some(col) = self
                        .saved_collections
                        .get(self.saved_collection_selected)
                    {
                        col.tracks.clone()
                    } else {
                        return Action::None;
                    }
                }
                _ => return Action::None,
            },
            _ => return Action::None,
        };
        if tracks.is_empty() {
            Action::None
        } else {
            Action::PlayTracks {
                tracks,
                start_index: 0,
            }
        }
    }

    fn open_multip_for_selected(&mut self) -> Action {
        let track = self
            .selected_track_for_action()
            .or_else(|| self.playback.current_track.clone());
        let Some(track) = track else {
            return Action::None;
        };
        let bvid = track.id.bvid.clone();
        self.multip_track = Some(track);
        self.multip_pages.clear();
        self.multip_selected = 0;
        self.multip_loading = true;
        if self.view != View::Pages {
            self.pages_return_view = self.view;
        }
        let _ = self.switch_view(View::Pages);
        Action::LoadVideoDetails(bvid)
    }

    fn move_queue_selected(&mut self, delta: isize) -> Action {
        if self.view != View::Queue || self.queue.len() < 2 {
            return Action::None;
        }
        let from = self.queue_selected;
        let to = if delta < 0 {
            if from == 0 {
                return Action::None;
            }
            from - 1
        } else {
            if from + 1 >= self.queue.len() {
                return Action::None;
            }
            from + 1
        };
        self.queue_selected = to;
        Action::MoveQueueItem { from, to }
    }

    fn cycle_avatar_style_and_persist(&mut self) -> Action {
        let next = self.config.avatar_style.next();
        self.config.avatar_style = next;
        self.set_toast(format!("已切换头像：{}", next.label()), false);
        Action::UpdateConfig(self.config.clone())
    }

    fn adjust_selected_setting(&mut self, dir: i32) -> Action {
        let Some(&field) = SettingsField::ALL.get(self.settings_selected) else {
            return Action::None;
        };
        match field {
            SettingsField::Theme => {
                let theme = if dir >= 0 {
                    next_theme(self.config.theme)
                } else {
                    prev_theme(self.config.theme)
                };
                self.config.theme = theme;
                self.visualizer.set_palette(theme);
            }
            SettingsField::DeckStyle => {
                let next = if dir >= 0 {
                    self.deck_style.next()
                } else {
                    self.deck_style.prev()
                };
                self.deck_style = next;
                self.config.deck_style = next;
            }
            SettingsField::AvatarStyle => {
                let next = if dir >= 0 {
                    self.config.avatar_style.next()
                } else {
                    self.config.avatar_style.prev()
                };
                self.config.avatar_style = next;
            }
            SettingsField::DefaultVisualizer => {
                let mode = if dir >= 0 {
                    next_visualizer_mode(self.config.default_visualizer)
                } else {
                    prev_visualizer_mode(self.config.default_visualizer)
                };
                self.config.default_visualizer = mode;
                self.visualizer.mode = mode;
            }
            SettingsField::PreferredQuality => {
                self.config.preferred_quality = cycle_quality(self.config.preferred_quality, dir);
            }
            SettingsField::DefaultPlayMode => {
                self.config.default_play_mode = if dir >= 0 {
                    next_play_mode(self.config.default_play_mode)
                } else {
                    prev_play_mode(self.config.default_play_mode)
                };
            }
            SettingsField::VisualizerFps => {
                let next = (self.config.visualizer_fps as i32 + dir * 5).clamp(5, 60) as u8;
                self.config.visualizer_fps = next;
            }
            SettingsField::ShowMiniVisualizer => {
                self.config.show_mini_visualizer = !self.config.show_mini_visualizer;
            }
            SettingsField::ShowLyricTranslation => {
                self.config.show_lyric_translation = !self.config.show_lyric_translation;
            }
            SettingsField::CoverCacheMaxMb => {
                let next = (self.config.cover_cache_max_mb as i64 + dir as i64 * 50)
                    .clamp(50, 2000) as u64;
                self.config.cover_cache_max_mb = next;
            }
            SettingsField::TerminalCmd => {
                self.terminal_cmd_input = self.config.terminal_cmd.join(" ");
                self.terminal_cmd_cursor = self.terminal_cmd_input.chars().count();
                self.editing_terminal_cmd = true;
                return Action::None;
            }
        }
        Action::UpdateConfig(self.config.clone())
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, area: Rect) -> Action {
        if self.qr_modal.is_some()
            || self.sms_modal.is_some()
            || self.new_playlist_modal.is_some()
            || self.rename_playlist_modal.is_some()
            || self.add_to_playlist_modal.is_some()
            || self.help_open
            || self.fullscreen_visualizer
            || self.lyrics_view_open
        {
            return Action::None;
        }

        if self.queue_modal_open {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    step_index(&mut self.queue_selected, self.queue.len(), 1);
                }
                MouseEventKind::ScrollUp => {
                    step_index(&mut self.queue_selected, self.queue.len(), -1);
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    let popup = crate::ui::queue_modal_rect(area);
                    if !rect_contains(popup, mouse.column, mouse.row) {
                        self.queue_modal_open = false;
                        return Action::None;
                    }
                    let list_rect = crate::ui::queue_modal_list_rect(popup);
                    if rect_contains(list_rect, mouse.column, mouse.row) && !self.queue.is_empty() {
                        let stride: usize = if list_rect.height >= 6 { 3 } else { 1 };
                        let vis_items = (list_rect.height as usize / stride).max(1);
                        let scroll = if self.queue_selected >= vis_items {
                            self.queue_selected + 1 - vis_items
                        } else {
                            0
                        };
                        let vis_row = (mouse.row - list_rect.y) as usize;
                        let row = (vis_row / stride) + scroll;
                        if row < self.queue.len() {
                            self.queue_selected = row;
                            let now = Instant::now();
                            let is_double = matches!(
                                self.last_click,
                                Some((prev_time, ClickTarget::ListRow, prev_row))
                                    if prev_row == row && now.duration_since(prev_time) <= DOUBLE_CLICK_WINDOW
                            );
                            if is_double {
                                self.last_click = None;
                                return self
                                    .queue
                                    .get(row)
                                    .cloned()
                                    .map(Action::PlayTrack)
                                    .unwrap_or(Action::None);
                            }
                            self.last_click = Some((now, ClickTarget::ListRow, row));
                        }
                    }
                }
                _ => {}
            }
            return Action::None;
        }

        let regions = compute_layout(area, self);
        let x = mouse.column;
        let y = mouse.row;

        match mouse.kind {
            MouseEventKind::ScrollDown => {
                self.move_selection(1);
                Action::None
            }
            MouseEventKind::ScrollUp => {
                self.move_selection(-1);
                Action::None
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(search_rect) = regions.search_input {
                    if rect_contains(search_rect, x, y) {
                        self.search_focused = true;
                        self.search_cursor = self.search_query.chars().count();
                        return Action::None;
                    }
                }
                if self.search_focused {
                    self.search_focused = false;
                }
                if self.editing_terminal_cmd {
                    let terminal_cmd_idx = SettingsField::ALL
                        .iter()
                        .position(|&f| f == SettingsField::TerminalCmd);
                    let clicked_terminal_cmd_row = self.view == View::Settings
                        && rect_contains(regions.main_list, x, y)
                        && regions
                            .settings_row_map
                            .get((y - regions.main_list.y) as usize)
                            .copied()
                            .flatten()
                            == terminal_cmd_idx;
                    if !clicked_terminal_cmd_row {
                        self.editing_terminal_cmd = false;
                    }
                }

                for (rect, target_view) in &regions.sidebar_items {
                    if rect_contains(*rect, x, y) {
                        return self.switch_view(*target_view);
                    }
                }

                if let Some(acc_rect) = regions.account_pill {
                    if rect_contains(acc_rect, x, y) {
                        return self.switch_view(View::Account);
                    }
                }

                if let Some(r) = regions.ctrl_prev {
                    if rect_contains(r, x, y) {
                        return Action::Previous;
                    }
                }
                if let Some(r) = regions.ctrl_play {
                    if rect_contains(r, x, y) {
                        return Action::PlayPause;
                    }
                }
                if let Some(r) = regions.ctrl_next {
                    if rect_contains(r, x, y) {
                        return Action::Next;
                    }
                }
                if let Some(r) = regions.ctrl_mode {
                    if rect_contains(r, x, y) {
                        return self.cycle_play_mode();
                    }
                }
                if let Some(r) = regions.ctrl_mute {
                    if rect_contains(r, x, y) {
                        return self.toggle_mute();
                    }
                }
                if let Some(r) = regions.ctrl_queue {
                    if rect_contains(r, x, y) {
                        self.queue_modal_open = !self.queue_modal_open;
                        clamp_selection(&mut self.queue_selected, self.queue.len());
                        return Action::None;
                    }
                }
                if let Some(r) = regions.home_lyrics_header {
                    if rect_contains(r, x, y) && self.view == View::Discover {
                        return self.switch_view(View::Lyrics);
                    }
                }
                if let Some(r) = regions.ctrl_like {
                    if rect_contains(r, x, y) {
                        if let Some(track) = self.playback.current_track.clone() {
                            return Action::ToggleLike(track);
                        }
                        return Action::None;
                    }
                }

                for (rect, style) in &regions.deck_tab_hits {
                    if rect_contains(*rect, x, y) && self.view == View::Discover {
                        if self.deck_style != *style {
                            return self.set_deck_style_and_persist(*style);
                        }
                        return Action::None;
                    }
                }

                for (rect, tab) in &regions.discover_tab_hits {
                    if rect_contains(*rect, x, y) && self.view == View::Discover {
                        if self.discover_tab != *tab {
                            self.discover_tab = *tab;
                            return self.auto_load_for_view(View::Discover);
                        }
                        return Action::None;
                    }
                }

                for (rect, tab) in &regions.search_tab_hits {
                    if rect_contains(*rect, x, y) && self.view == View::Search {
                        return self.switch_search_tab(*tab);
                    }
                }

                for (rect, tab) in &regions.library_tab_hits {
                    if rect_contains(*rect, x, y) && self.view == View::Library {
                        return self.switch_library_tab(*tab);
                    }
                }

                if let Some(av_rect) = regions.account_avatar {
                    if rect_contains(av_rect, x, y) && self.view == View::Account {
                        return self.cycle_avatar_style_and_persist();
                    }
                }

                for (rect, tab) in &regions.ranking_tab_hits {
                    if rect_contains(*rect, x, y) && self.view == View::Account {
                        if self.ranking_tab != *tab {
                            self.ranking_tab = *tab;
                            self.ranking_selected = 0;
                        }
                        return Action::None;
                    }
                }

                if let Some(seek_rect) = regions.seek_bar {
                    if rect_contains(seek_rect, x, y) {
                        self.last_seek_drag = Some(Instant::now());
                        return seek_action_from_click(seek_rect, x, self.playback.duration_ms);
                    }
                }

                if rect_contains(regions.main_list, x, y) {
                    let vis_row = (y - regions.main_list.y) as usize;
                    let target_row = if self.view == View::Settings {
                        regions.settings_row_map.get(vis_row).copied().flatten()
                    } else {
                        let stride = regions.list_item_height.max(1) as usize;
                        let row = (vis_row / stride) + regions.list_scroll_offset;
                        (row < self.current_list_len()).then_some(row)
                    };
                    if let Some(row) = target_row {
                        self.set_selected_index(row);
                        let now = Instant::now();
                        let is_double = matches!(
                            self.last_click,
                            Some((prev_time, ClickTarget::ListRow, prev_row))
                                if prev_row == row && now.duration_since(prev_time) <= DOUBLE_CLICK_WINDOW
                        );
                        if is_double {
                            self.last_click = None;
                            return self.activate_selected();
                        }
                        self.last_click = Some((now, ClickTarget::ListRow, row));
                    }
                }
                Action::None
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(seek_rect) = regions.seek_bar {
                    if rect_contains(seek_rect, x, y) {
                        let ready = self
                            .last_seek_drag
                            .is_none_or(|t| t.elapsed() >= SEEK_DRAG_THROTTLE);
                        if ready {
                            self.last_seek_drag = Some(Instant::now());
                            return seek_action_from_click(seek_rect, x, self.playback.duration_ms);
                        }
                    }
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    pub fn current_list_len(&self) -> usize {
        match self.view {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext => {
                    if self.home_showing_queue() {
                        self.queue.len()
                    } else {
                        self.toplist_tracks.len()
                    }
                }
                DiscoverTab::Toplist => self.toplist_tracks.len(),
                DiscoverTab::RegionRcmd => self.region_tracks.len(),
            },
            View::Search => {
                if self.search_tab == SearchTab::Local {
                    self.local_search_matches().len()
                } else if self.search_tab == SearchTab::Playlist {
                    if let Some(col) = &self.search_active_collection {
                        col.tracks.len()
                    } else {
                        self.search_collections.len()
                    }
                } else if self.search_showing_hot_tracks() {
                    self.toplist_tracks.len()
                } else {
                    self.search_results.len()
                }
            }
            View::Queue => self.queue.len(),
            View::Pages => self.multip_pages.len(),
            View::Library => match self.library_tab {
                LibraryTab::Liked => self.liked_tracks.len(),
                LibraryTab::Favorites => {
                    if self.fav_active_folder.is_some() {
                        self.fav_items.len()
                    } else {
                        self.fav_folders.len()
                    }
                }
                LibraryTab::Playlists => {
                    if self.playlist_active.is_some() {
                        self.playlist_tracks.len()
                    } else {
                        self.custom_playlists().len()
                    }
                }
                LibraryTab::History => self.history_tracks.len(),
                LibraryTab::Collections => {
                    if let Some(col) = &self.saved_collection_active {
                        col.tracks.len()
                    } else {
                        self.saved_collections.len()
                    }
                }
            },
            View::Settings => SettingsField::ALL.len(),
            View::Account => self.active_ranking_entries().len(),
            View::Lyrics => 0,
        }
    }

    pub fn current_selected_index(&self) -> usize {
        match self.view {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext => {
                    if self.home_showing_queue() {
                        self.queue_selected
                    } else {
                        self.toplist_selected
                    }
                }
                DiscoverTab::Toplist => self.toplist_selected,
                DiscoverTab::RegionRcmd => self.region_selected,
            },
            View::Search => {
                if self.search_tab == SearchTab::Local {
                    self.search_local_selected
                } else if self.search_tab == SearchTab::Playlist {
                    if self.search_active_collection.is_some() {
                        self.search_collection_track_selected
                    } else {
                        self.search_collection_selected
                    }
                } else if self.search_showing_hot_tracks() {
                    self.search_empty_selected
                } else {
                    self.search_selected
                }
            }
            View::Queue => self.queue_selected,
            View::Pages => self.multip_selected,
            View::Library => match self.library_tab {
                LibraryTab::Liked => self.liked_selected,
                LibraryTab::Favorites => {
                    if self.fav_active_folder.is_some() {
                        self.fav_item_selected
                    } else {
                        self.fav_folder_selected
                    }
                }
                LibraryTab::Playlists => {
                    if self.playlist_active.is_some() {
                        self.playlist_track_selected
                    } else {
                        self.playlist_selected
                    }
                }
                LibraryTab::History => self.history_selected,
                LibraryTab::Collections => {
                    if self.saved_collection_active.is_some() {
                        self.saved_collection_track_selected
                    } else {
                        self.saved_collection_selected
                    }
                }
            },
            View::Settings => self.settings_selected,
            View::Account => self.ranking_selected,
            View::Lyrics => 0,
        }
    }

    fn set_selected_index(&mut self, idx: usize) {
        match self.view {
            View::Discover => match self.discover_tab {
                DiscoverTab::UpNext => {
                    if self.home_showing_queue() {
                        self.queue_selected = idx;
                    } else {
                        self.toplist_selected = idx;
                    }
                }
                DiscoverTab::Toplist => self.toplist_selected = idx,
                DiscoverTab::RegionRcmd => self.region_selected = idx,
            },
            View::Search => {
                if self.search_tab == SearchTab::Local {
                    self.search_local_selected = idx;
                } else if self.search_tab == SearchTab::Playlist {
                    if self.search_active_collection.is_some() {
                        self.search_collection_track_selected = idx;
                    } else {
                        self.search_collection_selected = idx;
                    }
                } else if self.search_showing_hot_tracks() {
                    self.search_empty_selected = idx;
                } else {
                    self.search_selected = idx;
                }
            }
            View::Queue => self.queue_selected = idx,
            View::Pages => self.multip_selected = idx,
            View::Library => match self.library_tab {
                LibraryTab::Liked => self.liked_selected = idx,
                LibraryTab::Favorites => {
                    if self.fav_active_folder.is_some() {
                        self.fav_item_selected = idx;
                    } else {
                        self.fav_folder_selected = idx;
                    }
                }
                LibraryTab::Playlists => {
                    if self.playlist_active.is_some() {
                        self.playlist_track_selected = idx;
                    } else {
                        self.playlist_selected = idx;
                    }
                }
                LibraryTab::History => self.history_selected = idx,
                LibraryTab::Collections => {
                    if self.saved_collection_active.is_some() {
                        self.saved_collection_track_selected = idx;
                    } else {
                        self.saved_collection_selected = idx;
                    }
                }
            },
            View::Settings => self.settings_selected = idx,
            View::Account => self.ranking_selected = idx,
            View::Lyrics => {}
        }
    }

    pub fn settings_value_label(&self, field: SettingsField) -> String {
        match field {
            SettingsField::Theme => theme_label(self.config.theme).to_string(),
            SettingsField::DeckStyle => {
                format!("{} {}", self.deck_style.icon(), self.deck_style.label())
            }
            SettingsField::AvatarStyle => self.config.avatar_style.label().to_string(),
            SettingsField::DefaultVisualizer => {
                visualizer_mode_label(self.config.default_visualizer).to_string()
            }
            SettingsField::PreferredQuality => quality_label(self.config.preferred_quality).into(),
            SettingsField::DefaultPlayMode => play_mode_label(self.config.default_play_mode).into(),
            SettingsField::VisualizerFps => format!("{} 帧/秒", self.config.visualizer_fps),
            SettingsField::ShowMiniVisualizer => {
                if self.config.show_mini_visualizer {
                    "开启".into()
                } else {
                    "关闭".into()
                }
            }
            SettingsField::ShowLyricTranslation => {
                if self.config.show_lyric_translation {
                    "开启".into()
                } else {
                    "关闭".into()
                }
            }
            SettingsField::CoverCacheMaxMb => format!("{} MB", self.config.cover_cache_max_mb),
            SettingsField::TerminalCmd => {
                if self.editing_terminal_cmd {
                    self.terminal_cmd_input.clone()
                } else {
                    self.config.terminal_cmd.join(" ")
                }
            }
        }
    }

    pub fn playback_status_badge(&self) -> (&'static str, &'static str) {
        match self.playback.status {
            PlaybackStatus::Idle => ("■", "空闲"),
            PlaybackStatus::Loading => ("⟳", "加载中"),
            PlaybackStatus::Playing => ("▶", "播放中"),
            PlaybackStatus::Paused => ("⏸", "已暂停"),
            PlaybackStatus::Buffering => ("⟳", "缓冲中"),
            PlaybackStatus::Recovering => ("⟳", "恢复中"),
            PlaybackStatus::Ended => ("■", "已播完"),
            PlaybackStatus::Error => ("!", "播放出错"),
        }
    }

    pub fn active_palette(&self) -> ColorPalette {
        self.config.theme
    }
}

pub fn build_page_track(base: &Track, page: &PageInfo) -> Track {
    let mut track = base.clone();
    track.id.cid = page.cid.clone();
    track.part_title = Some(page.part.clone());
    track.duration_secs = page.duration_secs;
    track
}

pub fn play_mode_label(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Sequential => "顺序播放",
        PlayMode::LoopAll => "列表循环",
        PlayMode::LoopOne => "单曲循环",
        PlayMode::Shuffle => "随机播放",
    }
}

#[allow(dead_code)]
pub fn play_mode_short(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Sequential => "顺序",
        PlayMode::LoopAll => "循环",
        PlayMode::LoopOne => "单曲",
        PlayMode::Shuffle => "随机",
    }
}

pub fn quality_label(quality: AudioQuality) -> &'static str {
    match quality {
        AudioQuality::K64 => "标准 64K",
        AudioQuality::K132 => "较高 132K",
        AudioQuality::K192 => "极高 192K",
        AudioQuality::Dolby => "杜比全景声",
        AudioQuality::HiRes => "无损高解析",
    }
}

fn next_play_mode(mode: PlayMode) -> PlayMode {
    match mode {
        PlayMode::Sequential => PlayMode::LoopAll,
        PlayMode::LoopAll => PlayMode::LoopOne,
        PlayMode::LoopOne => PlayMode::Shuffle,
        PlayMode::Shuffle => PlayMode::Sequential,
    }
}

fn prev_play_mode(mode: PlayMode) -> PlayMode {
    match mode {
        PlayMode::Sequential => PlayMode::Shuffle,
        PlayMode::LoopAll => PlayMode::Sequential,
        PlayMode::LoopOne => PlayMode::LoopAll,
        PlayMode::Shuffle => PlayMode::LoopOne,
    }
}

fn cycle_quality(quality: AudioQuality, dir: i32) -> AudioQuality {
    let all = [
        AudioQuality::K64,
        AudioQuality::K132,
        AudioQuality::K192,
        AudioQuality::Dolby,
        AudioQuality::HiRes,
    ];
    let idx = all.iter().position(|&q| q == quality).unwrap_or(2) as i32;
    let next = (idx + dir).rem_euclid(all.len() as i32) as usize;
    all[next]
}

pub fn error_category_label(category: &str) -> &str {
    match category.trim().to_ascii_lowercase().as_str() {
        "playback" => "播放错误",
        "network" => "网络错误",
        "auth" => "认证错误",
        "risk_control" => "风控提示",
        "charge_only" => "充电专属",
        "upstream" => "接口错误",
        "keyring" => "密钥环错误",
        "config" => "配置错误",
        "internal" => "内部错误",
        _ => category,
    }
}

pub fn format_offset_ms(offset_ms: i64) -> String {
    if offset_ms > 0 {
        format!("+{offset_ms}ms")
    } else {
        format!("{offset_ms}ms")
    }
}

fn clamp_selection(index: &mut usize, len: usize) {
    if len == 0 {
        *index = 0;
    } else if *index >= len {
        *index = len - 1;
    }
}

fn step_index(index: &mut usize, len: usize, delta: isize) {
    if len == 0 {
        *index = 0;
        return;
    }
    let next = (*index as isize + delta).clamp(0, (len - 1) as isize) as usize;
    *index = next;
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or(s.len())
}

fn insert_char_at(s: &mut String, cursor: &mut usize, ch: char) {
    let byte_idx = char_to_byte_idx(s, *cursor);
    s.insert(byte_idx, ch);
    *cursor += 1;
}

fn delete_char_before(s: &mut String, cursor: &mut usize) {
    if *cursor == 0 {
        return;
    }
    let start = char_to_byte_idx(s, *cursor - 1);
    let end = char_to_byte_idx(s, *cursor);
    s.replace_range(start..end, "");
    *cursor -= 1;
}

fn delete_char_at(s: &mut String, cursor: usize) {
    if cursor >= s.chars().count() {
        return;
    }
    let start = char_to_byte_idx(s, cursor);
    let end = char_to_byte_idx(s, cursor + 1);
    s.replace_range(start..end, "");
}

fn rect_contains(rect: Rect, x: u16, y: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}

fn seek_action_from_click(seek_rect: Rect, x: u16, duration_ms: u64) -> Action {
    if duration_ms == 0 || seek_rect.width == 0 {
        return Action::None;
    }
    let rel = x.saturating_sub(seek_rect.x) as f64;
    let max_x = seek_rect.width.saturating_sub(1).max(1) as f64;
    let ratio = (rel / max_x).clamp(0.0, 1.0);
    Action::Seek((ratio * duration_ms as f64).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bilimusic_core::models::{Artist, LyricLine, ThemePreset, TrackId};

    fn sample_track(bvid: &str, cid: &str, title: &str) -> Track {
        Track {
            id: TrackId::new(bvid, cid),
            title: title.into(),
            artist: Artist {
                id: Some("1".into()),
                name: "Artist".into(),
            },
            duration_secs: 180,
            cover_url: String::new(),
            page_count: 2,
            part_title: None,
        }
    }

    #[test]
    fn search_focus_suppresses_global_single_key_shortcuts() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Search;
        app.search_focused = true;

        for ch in ['q', 'Q', ' ', 'j', 'k', 'v', 'V', 'c', 'u', '?'] {
            let action = app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            assert_eq!(action, Action::None, "key {ch:?} leaked while search focused");
            assert!(!app.fullscreen_visualizer);
            assert!(app.qr_modal.is_none());
            assert!(!app.help_open);
        }
        assert!(app.search_query.contains('q'));
        assert!(app.search_query.contains('Q'));
        assert!(app.search_query.contains(' '));
        assert!(app.search_query.contains('c'));
    }

    #[test]
    fn terminal_cmd_edit_suppresses_global_shortcuts_and_saves_on_enter() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Settings;
        app.settings_selected = SettingsField::ALL
            .iter()
            .position(|&f| f == SettingsField::TerminalCmd)
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.editing_terminal_cmd);

        app.terminal_cmd_input.clear();
        app.terminal_cmd_cursor = 0;
        for ch in "alacritty -e bilimusic".chars() {
            let act = app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            assert_eq!(act, Action::None);
        }
        let saved = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.editing_terminal_cmd);
        match saved {
            Action::UpdateConfig(cfg) => {
                assert_eq!(cfg.terminal_cmd, vec!["alacritty", "-e", "bilimusic"]);
            }
            other => panic!("expected UpdateConfig, got {other:?}"),
        }
    }

    #[test]
    fn theme_cycle_updates_visualizer_and_persists_config() {
        let mut app = App::new(AppConfig::default());
        assert_eq!(app.config.theme, ThemePreset::AppleRose);
        let action = app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.config.theme, ThemePreset::CatppuccinMocha);
        assert_eq!(app.visualizer.palette, ThemePreset::CatppuccinMocha);
        assert!(matches!(action, Action::UpdateConfig(_)));
    }

    #[test]
    fn double_click_on_search_row_plays_track() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Search;
        let track = sample_track("BV1test", "101", "初音ミク");
        app.search_results = vec![track.clone()];
        let area = Rect::new(0, 0, 100, 30);
        let regions = compute_layout(area, &app);
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: regions.main_list.x + 2,
            row: regions.main_list.y,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(click, area), Action::None);
        assert_eq!(
            app.handle_mouse(click, area),
            Action::PlayTracks {
                tracks: vec![track],
                start_index: 0,
            }
        );
    }

    #[test]
    fn seek_bar_click_and_drag_throttle_work() {
        let mut app = App::new(AppConfig::default());
        app.playback.duration_ms = 100_000;
        let area = Rect::new(0, 0, 100, 30);
        let regions = compute_layout(area, &app);
        let seek = regions.seek_bar.unwrap();
        let mid_x = seek.x + seek.width / 2;

        let down = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: mid_x,
            row: seek.y,
            modifiers: KeyModifiers::NONE,
        };
        match app.handle_mouse(down, area) {
            Action::Seek(ms) => assert!((40_000..=60_000).contains(&ms)),
            other => panic!("expected Seek, got {other:?}"),
        }

        // Immediate drag should be throttled
        let drag = MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: seek.x + seek.width - 1,
            row: seek.y,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(drag, area), Action::None);
    }

    #[test]
    fn multip_page_picker_builds_track_with_page_cid() {
        let base = sample_track("BV1multi", "111", "Album");
        let page = PageInfo {
            page: 2,
            cid: "222".into(),
            part: "Track 2".into(),
            duration_secs: 240,
        };
        let built = build_page_track(&base, &page);
        assert_eq!(built.id.bvid, "BV1multi");
        assert_eq!(built.id.cid, "222");
        assert_eq!(built.part_title.as_deref(), Some("Track 2"));
        assert_eq!(built.duration_secs, 240);
    }

    #[test]
    fn cjk_search_input_editing_is_utf8_safe() {
        let mut app = App::new(AppConfig::default());
        app.search_focused = true;
        for ch in ['音', '乐', '测'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(app.search_query, "音乐测");
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.search_query, "音测");
    }

    #[test]
    fn qr_modal_refresh_and_esc_handling() {
        let mut app = App::new(AppConfig::default());
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE)),
            Action::StartQrLogin
        );
        assert!(app.qr_modal.is_some());
        let first_id = app.qr_request_id;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)),
            Action::StartQrLogin
        );
        assert!(app.qr_request_id > first_id);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Action::None
        );
        assert!(app.qr_modal.is_none());
    }

    #[test]
    fn switch_view_and_outside_click_exit_terminal_cmd_edit_mode() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Settings;
        app.settings_selected = SettingsField::ALL
            .iter()
            .position(|&f| f == SettingsField::TerminalCmd)
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.editing_terminal_cmd);

        app.switch_view(View::Queue);
        assert!(!app.editing_terminal_cmd);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)),
            Action::Detach
        );

        app.switch_view(View::Settings);
        app.search_focused = true;
        app.switch_view(View::Search);
        assert!(!app.search_focused);

        app.switch_view(View::Settings);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.editing_terminal_cmd);

        let area = Rect::new(0, 0, 100, 30);
        let regions = compute_layout(area, &app);
        // Click on the first Settings row (Theme), outside TerminalCmd row.
        let outside_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: regions.main_list.x + 2,
            row: regions.main_list.y,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse(outside_click, area);
        assert!(!app.editing_terminal_cmd);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)),
            Action::Detach
        );
    }

    #[test]
    fn lyrics_toggle_uses_l_while_arrows_still_seek_and_adjust_settings() {
        let mut app = App::new(AppConfig::default());
        app.playback.duration_ms = 120_000;
        app.playback.position_ms = 20_000;

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)),
            Action::Seek(25_000)
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)),
            Action::Seek(15_000)
        );

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(app.view, View::Lyrics);

        let _ = app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_ne!(app.view, View::Lyrics);

        app.view = View::Settings;
        app.settings_selected = 0;
        let act = app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert!(matches!(act, Action::UpdateConfig(_)));
        assert_eq!(app.config.theme, ThemePreset::CatppuccinMocha);
    }

    #[test]
    fn lyrics_view_controls_toggle_translation_and_adjust_offset() {
        let mut app = App::new(AppConfig::default());
        app.playback.current_track = Some(sample_track("BV1lyr", "1", "歌曲"));
        app.lyrics = Some(LyricsDocument {
            source: "网易云音乐".into(),
            lines: vec![LyricLine {
                time_ms: 1000,
                text: "Hello".into(),
                translation: Some("你好".into()),
                words: Vec::new(),
            }],
            offset_ms: 0,
        });
        app.lyrics_view_open = true;

        let toggle = app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert!(!app.config.show_lyric_translation);
        assert!(matches!(toggle, Action::UpdateConfig(_)));

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE)),
            Action::SetLyricOffset(200)
        );
        assert_eq!(app.lyrics.as_ref().unwrap().offset_ms, 200);

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE)),
            Action::SetLyricOffset(0)
        );
        assert_eq!(app.lyrics.as_ref().unwrap().offset_ms, 0);

        let theme_act = app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert!(matches!(theme_act, Action::UpdateConfig(_)));

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)),
            Action::None
        );
        assert!(!app.lyrics_view_open);
    }

    #[test]
    fn sms_modal_input_focus_suppresses_global_shortcuts_and_advances_two_steps() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Account;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::NONE)),
            Action::None
        );
        assert!(app.sms_modal.is_some());
        assert!(app.is_text_input_focused());

        for ch in ['q', 'Q', ' ', 'l', 'v', 'V', 'c', 'u', 'f', 'R', '?'] {
            let act = app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            assert_eq!(act, Action::None, "key {ch:?} leaked while SMS modal open");
            assert!(!app.lyrics_view_open);
            assert!(!app.fullscreen_visualizer);
            assert!(app.qr_modal.is_none());
            assert!(!app.help_open);
        }

        let modal = app.sms_modal.as_mut().unwrap();
        modal.phone.clear();
        modal.phone_cursor = 0;
        for ch in "13800138000".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        let send = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            send,
            Action::StartSmsLogin {
                country_cid: "86".into(),
                phone: "13800138000".into(),
            }
        );
        let req_id = app.sms_request_id;
        app.apply_sms_code_sent(req_id, Ok("captcha-key-123".into()));
        assert_eq!(app.sms_modal.as_ref().unwrap().step, SmsStep::InputCode);

        for ch in "123456".chars() {
            let act = app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            assert_eq!(act, Action::None);
        }
        let submit = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            submit,
            Action::SubmitSmsCode {
                country_cid: "86".into(),
                phone: "13800138000".into(),
                code: "123456".into(),
                captcha_key: "captcha-key-123".into(),
            }
        );

        let submit_req_id = app.sms_request_id;
        assert_ne!(submit_req_id, req_id);
        // Stale request id must be ignored.
        app.apply_sms_login_result(req_id, Err("stale".into()));
        assert!(app.sms_modal.is_some());

        app.apply_sms_login_result(
            submit_req_id,
            Ok(AuthStatus {
                logged_in: true,
                uid: Some("42".into()),
                username: Some("Tester".into()),
                ..AuthStatus::default()
            }),
        );
        assert!(app.sms_modal.is_none());
        assert!(app.auth_status.logged_in);
        assert_eq!(app.toast.as_ref().unwrap().message, "短信登录成功！");
    }

    #[test]
    fn qr_modal_s_switches_to_sms_modal() {
        let mut app = App::new(AppConfig::default());
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE)),
            Action::StartQrLogin
        );
        assert!(app.qr_modal.is_some());
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            Action::None
        );
        assert!(app.qr_modal.is_none());
        assert!(app.sms_modal.is_some());
    }

    #[test]
    fn playlist_create_delete_and_builtin_protection() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Library;
        app.library_tab = LibraryTab::Playlists;
        app.playlists = vec![
            Playlist {
                id: LIKED_PLAYLIST_ID,
                name: "我喜欢的".into(),
                is_builtin_liked: true,
                track_count: 1,
            },
            Playlist {
                id: 2,
                name: "深夜歌单".into(),
                is_builtin_liked: false,
                track_count: 2,
            },
        ];

        // Built-in "我喜欢的" is excluded from 本地歌单, so index 0 is the custom playlist (id=2).
        assert_eq!(app.custom_playlists().len(), 1);
        app.playlist_selected = 0;

        // Rename custom playlist with `E`.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT)),
            Action::None
        );
        assert!(app.rename_playlist_modal.is_some());
        assert!(app.is_text_input_focused());
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::RenamePlaylist {
                playlist_id: 2,
                name: "深夜歌单".into(),
            }
        );
        assert!(app.rename_playlist_modal.is_none());

        // Custom playlist can be deleted.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)),
            Action::DeletePlaylist(2)
        );

        // Open create modal globally with `N` from Discover and verify focus guard.
        app.view = View::Discover;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT)),
            Action::None
        );
        assert!(app.new_playlist_modal.is_some());
        assert!(app.is_text_input_focused());
        for ch in "收藏q".chars() {
            assert_eq!(
                app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)),
                Action::None
            );
        }
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::CreatePlaylist("收藏q".into())
        );
        assert!(app.new_playlist_modal.is_none());

        // Inside playlist level: `d` removes track, switching tab resets active playlist.
        app.view = View::Library;
        app.library_tab = LibraryTab::Playlists;
        let track = sample_track("BV1pl", "77", "Track");
        app.playlist_active = Some(app.playlists[1].clone());
        app.playlist_tracks = vec![track.clone()];
        app.playlist_track_selected = 0;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)),
            Action::RemoveFromPlaylist {
                playlist_id: 2,
                bvid: "BV1pl".into(),
                cid: "77".into(),
            }
        );
        let _ = app.switch_library_tab(LibraryTab::Liked);
        let _ = app.switch_library_tab(LibraryTab::Playlists);
        assert!(app.playlist_active.is_none());
    }

    #[test]
    fn favorite_import_actions_and_unauthenticated_guard() {
        let mut app = App::new(AppConfig::default());
        app.library_tab = LibraryTab::Favorites;
        assert_eq!(app.switch_view(View::Library), Action::None);

        app.auth_status.logged_in = true;
        assert_eq!(app.switch_view(View::Library), Action::None); // already on Library
        app.view = View::Search;
        assert_eq!(app.switch_view(View::Library), Action::LoadFavFolders);

        let folder = FavFolder {
            id: 10,
            mid: 20,
            title: "二次元歌单".into(),
            media_count: 2,
            is_season: false,
        };
        app.fav_folders = vec![folder.clone()];
        app.fav_folder_selected = 0;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('I'), KeyModifiers::NONE)),
            Action::ImportFavFolder(folder.clone())
        );

        let track = sample_track("BV1fav", "99", "FavSong");
        app.fav_active_folder = Some(folder.clone());
        app.fav_items = vec![track];
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)),
            Action::ImportFavFolder(folder)
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Action::None
        );
        assert!(app.fav_active_folder.is_none());
    }

    #[test]
    fn error_occurred_maps_categories_to_simplified_chinese() {
        let mut app = App::new(AppConfig::default());
        for (raw, expected) in [
            ("playback", "播放错误"),
            ("network", "网络错误"),
            ("auth", "认证错误"),
            ("risk_control", "风控提示"),
            ("charge_only", "充电专属"),
            ("upstream", "接口错误"),
            ("keyring", "密钥环错误"),
            ("config", "配置错误"),
            ("internal", "内部错误"),
        ] {
            app.apply_signal(ClientEvent::ErrorOccurred {
                category: raw.into(),
                message: "测试".into(),
            });
            let toast = app.toast.as_ref().unwrap();
            assert!(toast.is_error);
            assert_eq!(toast.message, format!("{expected}：测试"));
        }
        assert_eq!(error_category_label("custom"), "custom");
    }

    #[test]
    fn discover_tabs_auto_load_and_roam_and_view_hotkeys() {
        let mut app = App::new(AppConfig::default());
        assert_eq!(app.view, View::Discover);
        assert_eq!(app.auto_load_current_view(), Action::LoadToplist);
        app.toplist_loading = false;

        let track = sample_track("BV1top", "1", "TopSong");
        app.toplist_tracks = vec![track.clone()];
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE)),
            Action::StartRoam("BV1top".into())
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)),
            Action::ToggleLike(track.clone())
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(app.discover_tab, DiscoverTab::Toplist);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE)),
            Action::LoadRegionRcmd { page: 1 }
        );
        assert_eq!(app.discover_tab, DiscoverTab::RegionRcmd);

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(app.view, View::Settings);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE)),
            Action::LoadPlaylistTracks(LIKED_PLAYLIST_ID)
        );
        assert_eq!(app.view, View::Library);
        assert_eq!(app.library_tab, LibraryTab::Liked);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE)),
            Action::LoadSavedCollections
        );
        assert_eq!(app.library_tab, LibraryTab::Collections);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(app.view, View::Lyrics);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::NONE)),
            Action::LoadListeningStats
        );
        assert_eq!(app.view, View::Account);

        // `o` toggles the floating queue popup from any view, and `Esc` closes it.
        assert!(!app.queue_modal_open);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)),
            Action::None
        );
        assert!(app.queue_modal_open);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Action::None
        );
        assert!(!app.queue_modal_open);
    }

    #[test]
    fn add_to_playlist_modal_picks_playlist_and_emits_action() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Search;
        let track = sample_track("BV1add", "11", "Song");
        app.search_results = vec![track.clone()];
        app.playlists = vec![
            Playlist {
                id: LIKED_PLAYLIST_ID,
                name: "我喜欢的".into(),
                is_builtin_liked: true,
                track_count: 0,
            },
            Playlist {
                id: 5,
                name: "跑步音乐".into(),
                is_builtin_liked: false,
                track_count: 3,
            },
        ];

        // `b` adds selected track from search list to custom playlist (我喜欢的 is excluded).
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE)),
            Action::None
        );
        assert!(app.add_to_playlist_modal.is_some());
        let act = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            act,
            Action::AddToPlaylist {
                playlist_id: 5,
                playlist_name: "跑步音乐".into(),
                track: track.clone(),
            }
        );
        assert!(app.add_to_playlist_modal.is_none());

        // `B` adds currently playing track (distinct from selected track).
        let playing = sample_track("BV1now", "22", "PlayingNow");
        app.playback.current_track = Some(playing.clone());
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::SHIFT)),
            Action::None
        );
        assert!(app.add_to_playlist_modal.is_some());
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::AddToPlaylist {
                playlist_id: 5,
                playlist_name: "跑步音乐".into(),
                track: playing,
            }
        );
    }

    #[test]
    fn next_previous_and_mute_unmute_round_trip() {
        let mut app = App::new(AppConfig::default());
        app.playback.volume = 0.75;
        assert!(!app.is_muted());

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            Action::Next
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)),
            Action::Previous
        );

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE)),
            Action::SetVolume(0.0)
        );
        assert!(app.is_muted());
        assert!((app.pre_mute_volume - 0.75).abs() < 1e-6);

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE)),
            Action::SetVolume(0.75)
        );
        assert!(!app.is_muted());
        assert!((app.playback.volume - 0.75).abs() < 1e-6);
    }

    #[test]
    fn s_cycles_play_mode_globally_and_uppercase_s_opens_sms_on_account() {
        let mut app = App::new(AppConfig::default());
        app.playback.play_mode = PlayMode::Sequential;

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            Action::SetPlayMode(PlayMode::LoopAll)
        );
        assert_eq!(app.playback.play_mode, PlayMode::LoopAll);

        app.view = View::Account;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            Action::SetPlayMode(PlayMode::LoopOne)
        );
        assert!(app.sms_modal.is_none());

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::NONE)),
            Action::None
        );
        assert!(app.sms_modal.is_some());
    }

    #[test]
    fn six_item_sidebar_library_subtabs_and_contextual_pages_esc_return() {
        let mut app = App::new(AppConfig::default());
        assert_eq!(View::ALL.len(), 4);
        assert_eq!(app.view, View::Discover);

        // Tab cycles through the 4 primary top-bar views.
        let expected_cycle = [
            View::Search,
            View::Library,
            View::Settings,
            View::Discover,
        ];
        for expected in expected_cycle {
            let _ = app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
            assert_eq!(app.view, expected);
        }

        // Library sub-tab switching with `]` and `[`.
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
        assert_eq!(app.view, View::Library);
        assert_eq!(app.library_tab, LibraryTab::Liked);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE)),
            Action::LoadPlaylists
        );
        assert_eq!(app.library_tab, LibraryTab::Playlists);
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE));
        assert_eq!(app.library_tab, LibraryTab::Favorites);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE)),
            Action::LoadHistory
        );
        assert_eq!(app.library_tab, LibraryTab::History);
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE));
        assert_eq!(app.library_tab, LibraryTab::Favorites);

        // Contextual View::Pages opened with `P` from Search, returns to Search on `Esc`.
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        assert_eq!(app.view, View::Search);
        app.search_results = vec![sample_track("BV1pages", "10", "MultiP")];
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::NONE)),
            Action::LoadVideoDetails("BV1pages".into())
        );
        assert_eq!(app.view, View::Pages);
        assert_eq!(app.pages_return_view, View::Search);

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(app.view, View::Search);
    }

    #[test]
    fn recent_searches_deduplicates_and_caps_at_eight() {
        let mut app = App::new(AppConfig::default());
        for i in 1..=10 {
            app.record_recent_search(&format!("query-{i}"));
        }
        assert_eq!(app.recent_searches.len(), 8);
        assert_eq!(app.recent_searches[0], "query-10");
        assert_eq!(app.recent_searches[7], "query-3");

        // Re-searching an existing query moves it to the front without duplicating.
        app.record_recent_search("  query-5  ");
        assert_eq!(app.recent_searches.len(), 8);
        assert_eq!(app.recent_searches[0], "query-5");
        assert_eq!(
            app.recent_searches.iter().filter(|q| q.as_str() == "query-5").count(),
            1
        );
    }

    #[test]
    fn resolve_cover_path_on_reconnect_finds_cached_cover() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!(
            "bilimusic-tui-cover-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();

        let cover_url = "https://i0.hdslb.com/bfs/archive/test_cover.jpg";
        let cached_file = cover_cache_path(&temp_dir, cover_url);
        std::fs::write(&cached_file, b"fake-jpeg").unwrap();

        let mut app = App::new(AppConfig::default());
        app.covers_dir = Some(temp_dir.clone());
        let mut track = sample_track("BV1cov", "1", "CoverSong");
        track.cover_url = cover_url.into();

        let state = PlaybackState {
            current_track: Some(track),
            ..Default::default()
        };
        app.apply_playback_state(state);

        assert_eq!(
            app.cover_path.as_deref(),
            Some(cached_file.to_string_lossy().as_ref())
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn search_empty_state_hot_tracks_are_selectable_and_playable() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Search;
        let t1 = sample_track("BV1hot1", "1", "热歌一");
        let t2 = sample_track("BV1hot2", "2", "热歌二");
        app.toplist_tracks = vec![t1.clone(), t2.clone()];

        assert!(app.search_showing_hot_tracks());
        assert_eq!(app.current_list_len(), 2);
        assert_eq!(app.current_selected_index(), 0);

        // Move down with j and play with Enter.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(app.current_selected_index(), 1);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::PlayTracks {
                tracks: vec![t1.clone(), t2.clone()],
                start_index: 1,
            }
        );

        // Move back up with k and play first hot track.
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE)),
            Action::None
        );
        assert_eq!(app.current_selected_index(), 0);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::PlayTracks {
                tracks: vec![t1, t2],
                start_index: 0,
            }
        );
    }

    #[test]
    fn pixel_deck_cycles_with_v_and_spins_only_when_playing() {
        let mut app = App::new(AppConfig::default());
        assert_eq!(app.deck_style, DeckStyle::BiliTv);
        assert_eq!(app.deck_step, 0);

        // Paused / Idle: tick must NOT advance deck_step.
        app.playback.status = PlaybackStatus::Paused;
        for _ in 0..6 {
            app.tick();
        }
        assert_eq!(app.deck_step, 0);

        // Playing: 2 ticks = 1 discrete animation step.
        app.playback.status = PlaybackStatus::Playing;
        app.tick();
        assert_eq!(app.deck_step, 0);
        app.tick();
        assert_eq!(app.deck_step, 1);
        app.tick();
        app.tick();
        assert_eq!(app.deck_step, 2);

        // Pause again: freezes immediately.
        app.playback.status = PlaybackStatus::Paused;
        for _ in 0..6 {
            app.tick();
        }
        assert_eq!(app.deck_step, 2);

        // V / v cycles BiliTv -> FallGuy -> PacMan -> Vinyl -> Cassette -> Cd -> BiliTv and persists config.
        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT)),
            Action::UpdateConfig(_)
        ));
        assert_eq!(app.deck_style, DeckStyle::FallGuy);
        assert_eq!(app.config.deck_style, DeckStyle::FallGuy);

        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE)),
            Action::UpdateConfig(_)
        ));
        assert_eq!(app.deck_style, DeckStyle::PacMan);

        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT)),
            Action::UpdateConfig(_)
        ));
        assert_eq!(app.deck_style, DeckStyle::Vinyl);

        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT)),
            Action::UpdateConfig(_)
        ));
        assert_eq!(app.deck_style, DeckStyle::Cassette);

        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE)),
            Action::UpdateConfig(_)
        ));
        assert_eq!(app.deck_style, DeckStyle::Cd);

        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT)),
            Action::UpdateConfig(_)
        ));
        assert_eq!(app.deck_style, DeckStyle::BiliTv);
    }

    #[test]
    fn like_shortcut_on_home_prefers_currently_playing_track_over_list_cursor() {
        let mut app = App::new(AppConfig::default());
        let first_in_queue = sample_track("BV1row0", "1", "列表第一首");
        let now_playing = sample_track("BV1now", "2", "正在播放的歌");
        app.queue = vec![first_in_queue, now_playing.clone()];
        app.queue_selected = 0;
        app.playback.current_track = Some(now_playing.clone());
        app.view = View::Discover;

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)),
            Action::ToggleLike(now_playing)
        );
    }

    #[test]
    fn context_playback_replaces_queue_for_single_search_playlist_and_keeps_queue_jump() {
        let mut app = App::new(AppConfig::default());
        let t1 = sample_track("BV1a", "1", "歌一");
        let t2 = sample_track("BV1b", "2", "歌二");
        let t3 = sample_track("BV1c", "3", "歌三");

        // 1) Discover -> Toplist plays the full toplist starting from selected track.
        app.view = View::Discover;
        app.discover_tab = DiscoverTab::Toplist;
        app.toplist_tracks = vec![t1.clone(), t2.clone()];
        app.toplist_selected = 1;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::PlayTracks {
                tracks: vec![t1.clone(), t2.clone()],
                start_index: 1,
            }
        );

        // 2) Search results play the full search list starting from selected track.
        app.view = View::Search;
        app.search_tab = SearchTab::Video;
        app.search_query = "测试".into();
        app.search_results = vec![t1.clone(), t2.clone(), t3.clone()];
        app.search_selected = 1;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::PlayTracks {
                tracks: vec![t1.clone(), t2.clone(), t3.clone()],
                start_index: 1,
            }
        );

        // 3) Library -> Liked plays the entire liked playlist from selected track.
        app.view = View::Library;
        app.library_tab = LibraryTab::Liked;
        app.liked_tracks = vec![t1.clone(), t3.clone()];
        app.liked_selected = 1;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::PlayTracks {
                tracks: vec![t1.clone(), t3.clone()],
                start_index: 1,
            }
        );

        // 4) Queue view jumps within the current queue via PlayTrack without replacing it.
        app.view = View::Queue;
        app.queue = vec![t1.clone(), t2.clone()];
        app.queue_selected = 1;
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::PlayTrack(t2)
        );
    }

    #[test]
    fn local_search_includes_all_playlists_collections_and_fav_folders_with_sources() {
        let mut app = App::new(AppConfig::default());
        let song = sample_track("BV1love", "1", "好想爱这个世界啊");
        app.liked_tracks = vec![song.clone()];
        app.all_playlist_tracks = vec![
            (2, "花花".into(), vec![song.clone()]),
            (3, "杰伦".into(), vec![song.clone()]),
        ];
        app.saved_collections = vec![BiliCollection {
            id: "season:1".into(),
            title: "华晨宇无损合集".into(),
            kind: bilimusic_core::models::CollectionKind::UgcSeason,
            owner: Artist {
                id: Some("1".into()),
                name: "音乐UP".into(),
            },
            cover_url: String::new(),
            tracks: vec![song.clone()],
        }];
        app.all_fav_folder_tracks = vec![(99, "默认收藏夹".into(), vec![song.clone()])];

        app.search_query = "好想爱这个世界".into();
        let matches = app.local_search_matches();
        let sources: Vec<LocalSearchSource> = matches.into_iter().map(|(_, s)| s).collect();
        assert_eq!(
            sources,
            vec![
                LocalSearchSource::Liked,
                LocalSearchSource::Playlist("花花".into()),
                LocalSearchSource::Playlist("杰伦".into()),
                LocalSearchSource::SavedCollection("华晨宇无损合集".into()),
                LocalSearchSource::FavFolder("默认收藏夹".into()),
            ]
        );
    }
}

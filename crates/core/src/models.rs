use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TrackId {
    pub bvid: String,
    pub cid: String,
}

impl TrackId {
    pub fn new(bvid: impl Into<String>, cid: impl Into<String>) -> Self {
        Self {
            bvid: bvid.into(),
            cid: cid.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub id: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageInfo {
    pub page: u32,
    pub cid: String,
    pub part: String,
    pub duration_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub title: String,
    pub artist: Artist,
    pub duration_secs: u64,
    pub cover_url: String,
    pub page_count: u32,
    pub part_title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionKind {
    UgcSeason,
    MultiP,
}

impl CollectionKind {
    pub fn label(self) -> &'static str {
        match self {
            CollectionKind::UgcSeason => "UP主合集",
            CollectionKind::MultiP => "多P歌单",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiliCollection {
    pub id: String,
    pub kind: CollectionKind,
    pub title: String,
    pub owner: Artist,
    pub cover_url: String,
    pub tracks: Vec<Track>,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AudioQuality {
    K64,
    K132,
    #[default]
    K192,
    Dolby,
    HiRes,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayMode {
    #[default]
    Sequential,
    LoopAll,
    LoopOne,
    Shuffle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    #[default]
    Idle,
    Loading,
    Playing,
    Paused,
    Buffering,
    Recovering,
    Ended,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaybackState {
    pub status: PlaybackStatus,
    pub current_track: Option<Track>,
    pub current_index: Option<usize>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: f64,
    pub muted: bool,
    pub play_mode: PlayMode,
    pub error_message: Option<String>,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Idle,
            current_track: None,
            current_index: None,
            position_ms: 0,
            duration_ms: 0,
            volume: 1.0,
            muted: false,
            play_mode: PlayMode::Sequential,
            error_message: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualizerMode {
    #[default]
    SpectrumBars,
    MirrorSpectrum,
    Waveform,
    Spectrogram,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckStyle {
    #[default]
    BiliTv,
    FallGuy,
    PacMan,
    Vinyl,
    Cassette,
    Cd,
}

impl DeckStyle {
    pub const ALL: [DeckStyle; 6] = [
        DeckStyle::BiliTv,
        DeckStyle::FallGuy,
        DeckStyle::PacMan,
        DeckStyle::Vinyl,
        DeckStyle::Cassette,
        DeckStyle::Cd,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DeckStyle::BiliTv => "小电视",
            DeckStyle::FallGuy => "糖豆人",
            DeckStyle::PacMan => "吃豆人",
            DeckStyle::Vinyl => "黑胶",
            DeckStyle::Cassette => "磁带",
            DeckStyle::Cd => "CD",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            DeckStyle::BiliTv => "▣",
            DeckStyle::FallGuy => "◈",
            DeckStyle::PacMan => "◐",
            DeckStyle::Vinyl => "◉",
            DeckStyle::Cassette => "⊡",
            DeckStyle::Cd => "◎",
        }
    }

    pub fn next(self) -> Self {
        match self {
            DeckStyle::BiliTv => DeckStyle::FallGuy,
            DeckStyle::FallGuy => DeckStyle::PacMan,
            DeckStyle::PacMan => DeckStyle::Vinyl,
            DeckStyle::Vinyl => DeckStyle::Cassette,
            DeckStyle::Cassette => DeckStyle::Cd,
            DeckStyle::Cd => DeckStyle::BiliTv,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            DeckStyle::BiliTv => DeckStyle::Cd,
            DeckStyle::FallGuy => DeckStyle::BiliTv,
            DeckStyle::PacMan => DeckStyle::FallGuy,
            DeckStyle::Vinyl => DeckStyle::PacMan,
            DeckStyle::Cassette => DeckStyle::Vinyl,
            DeckStyle::Cd => DeckStyle::Cassette,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualizerFrame {
    pub bars: Vec<u8>,
    pub peaks: Vec<u8>,
    pub waveform: Vec<i8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthStatus {
    pub logged_in: bool,
    pub uid: Option<String>,
    pub username: Option<String>,
    pub avatar_url: Option<String>,
    pub degraded_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrLoginInfo {
    pub url: String,
    pub qrcode_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QrPollStatus {
    Waiting,
    Scanned,
    Success,
    Expired,
    Unknown,
}

impl QrPollStatus {
    pub fn from_code(code: i32) -> Self {
        match code {
            86101 => Self::Waiting,
            86090 => Self::Scanned,
            0 => Self::Success,
            86038 => Self::Expired,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarStyle {
    #[default]
    Headphone,
    CyberCat,
    PixelGhost,
    RetroRobot,
    VinylDisc,
}

impl AvatarStyle {
    pub const ALL: [AvatarStyle; 5] = [
        AvatarStyle::Headphone,
        AvatarStyle::CyberCat,
        AvatarStyle::PixelGhost,
        AvatarStyle::RetroRobot,
        AvatarStyle::VinylDisc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AvatarStyle::Headphone => "耳机笑脸",
            AvatarStyle::CyberCat => "赛博小猫",
            AvatarStyle::PixelGhost => "像素幽灵",
            AvatarStyle::RetroRobot => "复古机器人",
            AvatarStyle::VinylDisc => "黑胶唱片",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    #[default]
    AppleRose,
    CatppuccinMocha,
    Nord,
    Gruvbox,
    CyberNeon,
    TerminalNative,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub is_builtin_liked: bool,
    pub track_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub items: Vec<Track>,
    pub current_index: Option<usize>,
    pub position_ms: u64,
    pub play_mode: PlayMode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricWord {
    pub start_ms: u64,
    pub duration_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
    pub translation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<LyricWord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsDocument {
    pub source: String,
    pub lines: Vec<LyricLine>,
    pub offset_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavFolder {
    pub id: i64,
    pub mid: i64,
    pub title: String,
    pub media_count: u32,
    pub is_season: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningRankEntry {
    pub track: Track,
    pub play_count: u64,
    pub total_listened_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnualTag {
    pub label: String,
    pub category: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningStats {
    pub total_listened_ms: u64,
    pub total_plays: u64,
    pub unique_tracks: u64,
    pub weekly_top: Vec<ListeningRankEntry>,
    pub all_time_top: Vec<ListeningRankEntry>,
    pub annual_tags: Vec<AnnualTag>,
    /// Play counts for Monday (0) .. Sunday (6) over the last 7 days.
    #[serde(default)]
    pub weekly_daily_counts: [u64; 7],
    /// Time-of-day distribution percentages: [晨(5-10), 昼(11-17), 昏(18-21), 夜(22-4)].
    #[serde(default)]
    pub time_distribution_pct: [u8; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_id_dedup_key_combines_bvid_and_cid() {
        let a = TrackId::new("BV1xx411c7mD", "12345");
        let b = TrackId::new("BV1xx411c7mD", "12345");
        let c = TrackId::new("BV1xx411c7mD", "67890");
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn qr_poll_status_maps_bilibili_codes() {
        assert_eq!(QrPollStatus::from_code(86101), QrPollStatus::Waiting);
        assert_eq!(QrPollStatus::from_code(86090), QrPollStatus::Scanned);
        assert_eq!(QrPollStatus::from_code(0), QrPollStatus::Success);
        assert_eq!(QrPollStatus::from_code(86038), QrPollStatus::Expired);
        assert_eq!(QrPollStatus::from_code(99999), QrPollStatus::Unknown);
    }

    #[test]
    fn playback_status_has_eight_expected_states() {
        let states = [
            PlaybackStatus::Idle,
            PlaybackStatus::Loading,
            PlaybackStatus::Playing,
            PlaybackStatus::Paused,
            PlaybackStatus::Buffering,
            PlaybackStatus::Recovering,
            PlaybackStatus::Ended,
            PlaybackStatus::Error,
        ];
        assert_eq!(states.len(), 8);
        assert_eq!(PlaybackStatus::default(), PlaybackStatus::Idle);
        assert_eq!(PlaybackState::default().volume, 1.0);
    }

    #[test]
    fn theme_and_visualizer_defaults_and_presets() {
        assert_eq!(ThemePreset::default(), ThemePreset::AppleRose);
        assert_eq!(VisualizerMode::default(), VisualizerMode::SpectrumBars);
        assert_eq!(AudioQuality::default(), AudioQuality::K192);
        let themes = [
            ThemePreset::AppleRose,
            ThemePreset::CatppuccinMocha,
            ThemePreset::Nord,
            ThemePreset::Gruvbox,
            ThemePreset::CyberNeon,
            ThemePreset::TerminalNative,
        ];
        assert_eq!(themes.len(), 6);
        let modes = [
            VisualizerMode::SpectrumBars,
            VisualizerMode::MirrorSpectrum,
            VisualizerMode::Waveform,
            VisualizerMode::Spectrogram,
        ];
        assert_eq!(modes.len(), 4);
    }

    #[test]
    fn audio_quality_orders_lowest_to_highest() {
        assert!(AudioQuality::K64 < AudioQuality::K132);
        assert!(AudioQuality::K132 < AudioQuality::K192);
        assert!(AudioQuality::K192 < AudioQuality::Dolby);
        assert!(AudioQuality::Dolby < AudioQuality::HiRes);
    }

    #[test]
    fn phase2_models_round_trip_serde() {
        let playlist = Playlist {
            id: 1,
            name: "我喜欢的".into(),
            is_builtin_liked: true,
            track_count: 3,
        };
        let decoded_playlist: Playlist =
            serde_json::from_str(&serde_json::to_string(&playlist).unwrap()).unwrap();
        assert_eq!(decoded_playlist, playlist);

        let track = Track {
            id: TrackId::new("BV1xx411c7mD", "111"),
            title: "Track".into(),
            artist: Artist {
                id: Some("42".into()),
                name: "Artist".into(),
            },
            duration_secs: 180,
            cover_url: "https://example.com/cover.jpg".into(),
            page_count: 1,
            part_title: None,
        };
        let snapshot = QueueSnapshot {
            items: vec![track],
            current_index: Some(0),
            position_ms: 12_345,
            play_mode: PlayMode::Shuffle,
        };
        let decoded_snapshot: QueueSnapshot =
            serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
        assert_eq!(decoded_snapshot, snapshot);

        let lyrics = LyricsDocument {
            source: "netease".into(),
            lines: vec![LyricLine {
                time_ms: 1000,
                text: "Hello".into(),
                translation: Some("你好".into()),
                words: Vec::new(),
            }],
            offset_ms: -250,
        };
        let decoded_lyrics: LyricsDocument =
            serde_json::from_str(&serde_json::to_string(&lyrics).unwrap()).unwrap();
        assert_eq!(decoded_lyrics, lyrics);

        let folder = FavFolder {
            id: 10,
            mid: 20,
            title: "Favorites".into(),
            media_count: 5,
            is_season: false,
        };
        let decoded_folder: FavFolder =
            serde_json::from_str(&serde_json::to_string(&folder).unwrap()).unwrap();
        assert_eq!(decoded_folder, folder);
    }
}

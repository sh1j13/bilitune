use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use bilimusic_core::error::{BiliError, Result};
use bilimusic_core::models::{PlayMode, PlaybackState, PlaybackStatus, Track};
use tokio::sync::{Mutex, watch};
use zbus::fdo;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use crate::dbus::MPRIS_PLAYER_INTERFACE;
use crate::dbus::control::map_bili_error;
use crate::player::PlayerService;

pub const MPRIS_IDENTITY: &str = "BiliMusic";
pub const MPRIS_DESKTOP_ENTRY: &str = "bilimusic";
const NO_TRACK_PATH: &str = "/io/github/bilimusic/track";

pub fn split_terminal_cmd(cmd: &[String]) -> Result<(&str, &[String])> {
    let Some(program) = cmd.first().map(String::as_str) else {
        return Err(BiliError::InvalidArgument(
            "terminal_cmd must not be empty".into(),
        ));
    };
    if program.trim().is_empty() {
        return Err(BiliError::InvalidArgument(
            "terminal_cmd program must not be empty".into(),
        ));
    }
    Ok((program, &cmd[1..]))
}

fn resolve_bilimusic_arg(arg: &str) -> String {
    if arg != "bilimusic" {
        return arg.to_string();
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("bilimusic");
            if sibling.is_file() {
                return sibling.to_string_lossy().into_owned();
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let local_bin = Path::new(&home).join(".local/bin/bilimusic");
        if local_bin.is_file() {
            return local_bin.to_string_lossy().into_owned();
        }
    }
    arg.to_string()
}

pub fn spawn_terminal_detached(cmd: &[String]) -> Result<()> {
    let (program, raw_args) = split_terminal_cmd(cmd)?;
    let args: Vec<String> = raw_args.iter().map(|a| resolve_bilimusic_arg(a)).collect();
    let mut command = Command::new(program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut child = command.spawn().map_err(|err| {
        BiliError::Internal(format!("failed to spawn terminal '{program}': {err}"))
    })?;

    let _ = std::thread::Builder::new()
        .name("bilimusic-raise-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });

    Ok(())
}

fn encode_object_path_segment(raw: &str) -> String {
    if raw.is_empty() {
        return "unknown".to_string();
    }
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(byte as char);
        } else {
            out.push('_');
            let hi = hex_digit(byte >> 4);
            let lo = hex_digit(byte & 0x0f);
            out.push(hi);
            out.push(lo);
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'a' + (nibble - 10)) as char,
        _ => unreachable!(),
    }
}

pub fn track_object_path(track: &Track) -> ObjectPath<'static> {
    let bvid = encode_object_path_segment(&track.id.bvid);
    let cid = encode_object_path_segment(&track.id.cid);
    let raw = format!("{NO_TRACK_PATH}/{bvid}/{cid}");
    ObjectPath::try_from(raw)
        .expect("sanitized track object path must always be valid")
        .into_owned()
}

pub fn path_to_file_url(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut url = String::with_capacity("file://".len() + bytes.len());
    url.push_str("file://");
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            url.push(byte as char);
        } else {
            url.push('%');
            let hi = hex_digit(byte >> 4).to_ascii_uppercase();
            let lo = hex_digit(byte & 0x0f).to_ascii_uppercase();
            url.push(hi);
            url.push(lo);
        }
    }
    Some(url)
}

fn ms_to_us_i64(ms: u64) -> i64 {
    i64::try_from(ms.saturating_mul(1000)).unwrap_or(i64::MAX)
}

fn owned_value(value: Value<'_>) -> OwnedValue {
    value
        .try_into()
        .expect("primitive MPRIS metadata values convert to OwnedValue")
}

pub fn build_mpris_metadata(
    track: &Track,
    cover_path: Option<&Path>,
) -> HashMap<String, OwnedValue> {
    let mut meta = HashMap::with_capacity(6);
    meta.insert(
        "mpris:trackid".to_string(),
        owned_value(Value::from(track_object_path(track))),
    );
    let length_us = i64::try_from(track.duration_secs.saturating_mul(1_000_000)).unwrap_or(i64::MAX);
    meta.insert("mpris:length".to_string(), owned_value(Value::from(length_us)));
    meta.insert(
        "xesam:title".to_string(),
        owned_value(Value::from(track.title.clone())),
    );
    meta.insert(
        "xesam:artist".to_string(),
        owned_value(Value::from(vec![track.artist.name.clone()])),
    );
    let album = track
        .part_title
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Bilibili".to_string());
    meta.insert("xesam:album".to_string(), owned_value(Value::from(album)));
    if let Some(art_url) = cover_path.and_then(path_to_file_url) {
        meta.insert(
            "mpris:artUrl".to_string(),
            owned_value(Value::from(art_url)),
        );
    }
    meta
}

pub fn mpris_playback_status(status: PlaybackStatus) -> &'static str {
    match status {
        PlaybackStatus::Playing
        | PlaybackStatus::Buffering
        | PlaybackStatus::Loading
        | PlaybackStatus::Recovering => "Playing",
        PlaybackStatus::Paused => "Paused",
        PlaybackStatus::Idle | PlaybackStatus::Ended | PlaybackStatus::Error => "Stopped",
    }
}

pub fn mpris_loop_status(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Sequential | PlayMode::Shuffle => "None",
        PlayMode::LoopOne => "Track",
        PlayMode::LoopAll => "Playlist",
    }
}

pub fn apply_mpris_loop_status(current: PlayMode, loop_status: &str) -> Result<PlayMode> {
    match loop_status {
        "None" => Ok(if current == PlayMode::Shuffle {
            PlayMode::Shuffle
        } else {
            PlayMode::Sequential
        }),
        "Track" => Ok(PlayMode::LoopOne),
        "Playlist" => Ok(PlayMode::LoopAll),
        other => Err(BiliError::InvalidArgument(format!(
            "unsupported LoopStatus: {other}"
        ))),
    }
}

pub fn apply_mpris_shuffle(current: PlayMode, shuffle: bool) -> PlayMode {
    if shuffle {
        PlayMode::Shuffle
    } else if current == PlayMode::Shuffle {
        PlayMode::Sequential
    } else {
        current
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MprisSnapshot {
    pub playback_status: &'static str,
    pub loop_status: &'static str,
    pub shuffle: bool,
    pub volume: f64,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_seek: bool,
    pub track: Option<Track>,
    pub cover_path: Option<PathBuf>,
}

impl MprisSnapshot {
    pub fn from_parts(state: &PlaybackState, queue_len: usize, cover_path: Option<PathBuf>) -> Self {
        let has_queue = queue_len > 0;
        let can_seek = state.current_track.is_some() && state.duration_ms > 0;
        Self {
            playback_status: mpris_playback_status(state.status),
            loop_status: mpris_loop_status(state.play_mode),
            shuffle: state.play_mode == PlayMode::Shuffle,
            volume: state.volume,
            can_go_next: has_queue,
            can_go_previous: has_queue,
            can_play: has_queue,
            can_pause: has_queue,
            can_seek,
            track: state.current_track.clone(),
            cover_path,
        }
    }

    pub fn apply_state(&mut self, state: &PlaybackState) {
        self.playback_status = mpris_playback_status(state.status);
        self.loop_status = mpris_loop_status(state.play_mode);
        self.shuffle = state.play_mode == PlayMode::Shuffle;
        self.volume = state.volume;
        self.can_seek = state.current_track.is_some() && state.duration_ms > 0;
        if self.track != state.current_track {
            self.track = state.current_track.clone();
            self.cover_path = None;
        }
    }

    pub fn apply_metadata(&mut self, track: Option<Track>, cover_path: Option<PathBuf>) {
        self.track = track;
        self.cover_path = cover_path;
        if self.track.is_none() {
            self.can_seek = false;
        }
    }

    pub fn apply_queue_len(&mut self, queue_len: usize) {
        let has_queue = queue_len > 0;
        self.can_go_next = has_queue;
        self.can_go_previous = has_queue;
        self.can_play = has_queue;
        self.can_pause = has_queue;
    }

    pub fn diff_changed_properties(&self, prev: &Self) -> HashMap<&'static str, Value<'static>> {
        let mut changed = HashMap::new();
        if self.playback_status != prev.playback_status {
            changed.insert("PlaybackStatus", Value::from(self.playback_status));
        }
        if self.loop_status != prev.loop_status {
            changed.insert("LoopStatus", Value::from(self.loop_status));
        }
        if self.shuffle != prev.shuffle {
            changed.insert("Shuffle", Value::from(self.shuffle));
        }
        if self.volume.to_bits() != prev.volume.to_bits() {
            changed.insert("Volume", Value::from(self.volume));
        }
        if self.can_go_next != prev.can_go_next {
            changed.insert("CanGoNext", Value::from(self.can_go_next));
        }
        if self.can_go_previous != prev.can_go_previous {
            changed.insert("CanGoPrevious", Value::from(self.can_go_previous));
        }
        if self.can_play != prev.can_play {
            changed.insert("CanPlay", Value::from(self.can_play));
        }
        if self.can_pause != prev.can_pause {
            changed.insert("CanPause", Value::from(self.can_pause));
        }
        if self.can_seek != prev.can_seek {
            changed.insert("CanSeek", Value::from(self.can_seek));
        }
        if self.track != prev.track || self.cover_path != prev.cover_path {
            let meta = self
                .track
                .as_ref()
                .map(|t| build_mpris_metadata(t, self.cover_path.as_deref()))
                .unwrap_or_default();
            changed.insert("Metadata", Value::from(meta));
        }
        changed
    }
}

pub async fn emit_player_properties_changed(
    emitter: &SignalEmitter<'_>,
    changed: HashMap<&'static str, Value<'static>>,
) -> zbus::Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    let iface = MPRIS_PLAYER_INTERFACE
        .try_into()
        .expect("static MPRIS player interface name is valid");
    fdo::Properties::properties_changed(emitter, iface, changed, Cow::Borrowed(&[])).await
}

pub struct MprisRoot {
    player: Arc<Mutex<PlayerService>>,
    shutdown_tx: watch::Sender<bool>,
}

impl MprisRoot {
    pub fn new(player: Arc<Mutex<PlayerService>>, shutdown_tx: watch::Sender<bool>) -> Self {
        Self {
            player,
            shutdown_tx,
        }
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl MprisRoot {
    async fn raise(&self) -> fdo::Result<()> {
        let cmd = self.player.lock().await.config().terminal_cmd.clone();
        if let Err(err) = spawn_terminal_detached(&cmd) {
            tracing::error!(error = %err, "failed to launch terminal for MPRIS Raise()");
            self.player
                .lock()
                .await
                .emit_error("internal", format!("failed to launch terminal: {err}"));
            return Err(map_bili_error(err));
        }
        Ok(())
    }

    async fn quit(&self) -> fdo::Result<()> {
        let _ = self.shutdown_tx.send(true);
        Ok(())
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn identity(&self) -> &'static str {
        MPRIS_IDENTITY
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn desktop_entry(&self) -> &'static str {
        MPRIS_DESKTOP_ENTRY
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

pub struct MprisPlayer {
    player: Arc<Mutex<PlayerService>>,
}

impl MprisPlayer {
    pub fn new(player: Arc<Mutex<PlayerService>>) -> Self {
        Self { player }
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl MprisPlayer {
    async fn next(&self) -> fdo::Result<()> {
        self.player.lock().await.next().await.map_err(map_bili_error)
    }

    async fn previous(&self) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .previous()
            .await
            .map_err(map_bili_error)
    }

    async fn pause(&self) -> fdo::Result<()> {
        self.player.lock().await.pause().map_err(map_bili_error)
    }

    async fn play_pause(&self) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .play_pause()
            .await
            .map_err(map_bili_error)
    }

    async fn stop(&self) -> fdo::Result<()> {
        self.player.lock().await.stop().map_err(map_bili_error)
    }

    async fn play(&self) -> fdo::Result<()> {
        self.player.lock().await.play().await.map_err(map_bili_error)
    }

    async fn seek(
        &self,
        offset_us: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let clamped_ms = {
            let mut player = self.player.lock().await;
            let state = player.state();
            if state.current_track.is_none() || state.duration_ms == 0 {
                return Ok(());
            }
            let delta_ms = (offset_us as i128) / 1000;
            let raw_target = (state.position_ms as i128 + delta_ms)
                .clamp(0, u64::MAX as i128) as u64;
            let clamped = raw_target.min(state.duration_ms);
            player.seek(clamped).map_err(map_bili_error)?;
            clamped
        };
        let _ = Self::seeked(&emitter, ms_to_us_i64(clamped_ms)).await;
        Ok(())
    }

    async fn set_position(
        &self,
        track_id: ObjectPath<'_>,
        position_us: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        if position_us < 0 {
            return Ok(());
        }
        let target_ms = {
            let mut player = self.player.lock().await;
            let state = player.state();
            let Some(ref current_track) = state.current_track else {
                return Ok(());
            };
            if track_object_path(current_track) != track_id {
                return Ok(());
            }
            let duration_us = ms_to_us_i64(state.duration_ms);
            if duration_us > 0 && position_us > duration_us {
                return Ok(());
            }
            let target_ms = (position_us / 1000) as u64;
            player.seek(target_ms).map_err(map_bili_error)?;
            target_ms
        };
        let _ = Self::seeked(&emitter, ms_to_us_i64(target_ms)).await;
        Ok(())
    }

    #[zbus(signal)]
    pub async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    async fn playback_status(&self) -> String {
        let status = self.player.lock().await.state().status;
        mpris_playback_status(status).to_string()
    }

    #[zbus(property)]
    async fn loop_status(&self) -> String {
        let mode = self.player.lock().await.state().play_mode;
        mpris_loop_status(mode).to_string()
    }

    #[zbus(property)]
    async fn set_loop_status(&self, value: String) -> fdo::Result<()> {
        let mut player = self.player.lock().await;
        let current = player.state().play_mode;
        let next = apply_mpris_loop_status(current, &value).map_err(map_bili_error)?;
        player.set_play_mode(next);
        Ok(())
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn set_rate(&self, value: f64) -> fdo::Result<()> {
        if (value - 1.0).abs() <= f64::EPSILON {
            Ok(())
        } else {
            Err(fdo::Error::InvalidArgs(
                "InvalidArgument: playback rate is fixed at 1.0".into(),
            ))
        }
    }

    #[zbus(property)]
    async fn shuffle(&self) -> bool {
        self.player.lock().await.state().play_mode == PlayMode::Shuffle
    }

    #[zbus(property)]
    async fn set_shuffle(&self, value: bool) {
        let mut player = self.player.lock().await;
        let current = player.state().play_mode;
        let next = apply_mpris_shuffle(current, value);
        if next != current {
            player.set_play_mode(next);
        }
    }

    #[zbus(property)]
    async fn metadata(&self) -> HashMap<String, OwnedValue> {
        let player = self.player.lock().await;
        let state = player.state();
        let cover = player.current_cover_path();
        state
            .current_track
            .as_ref()
            .map(|t| build_mpris_metadata(t, cover.as_deref()))
            .unwrap_or_default()
    }

    #[zbus(property)]
    async fn volume(&self) -> f64 {
        self.player.lock().await.state().volume
    }

    #[zbus(property)]
    async fn set_volume(&self, value: f64) -> fdo::Result<()> {
        self.player
            .lock()
            .await
            .set_volume(value)
            .map_err(map_bili_error)
    }

    #[zbus(property(emits_changed_signal = "false"))]
    async fn position(&self) -> i64 {
        ms_to_us_i64(self.player.lock().await.state().position_ms)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    async fn can_go_next(&self) -> bool {
        self.player.lock().await.queue_len() > 0
    }

    #[zbus(property)]
    async fn can_go_previous(&self) -> bool {
        self.player.lock().await.queue_len() > 0
    }

    #[zbus(property)]
    async fn can_play(&self) -> bool {
        self.player.lock().await.queue_len() > 0
    }

    #[zbus(property)]
    async fn can_pause(&self) -> bool {
        self.player.lock().await.queue_len() > 0
    }

    #[zbus(property)]
    async fn can_seek(&self) -> bool {
        let state = self.player.lock().await.state();
        state.current_track.is_some() && state.duration_ms > 0
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bilimusic_core::models::{Artist, TrackId};

    fn mock_track(bvid: &str) -> Track {
        Track {
            id: TrackId::new(bvid, "12345"),
            title: "Test Title".into(),
            artist: Artist {
                id: Some("42".into()),
                name: "Test Artist".into(),
            },
            duration_secs: 180,
            cover_url: "https://i0.hdslb.com/bfs/archive/test.jpg".into(),
            page_count: 1,
            part_title: None,
        }
    }

    #[test]
    fn mpris_metadata_uses_microseconds_and_file_art_url() {
        let track = mock_track("BV1xx");
        let meta = build_mpris_metadata(&track, Some(Path::new("/tmp/cover.jpg")));

        let title: &str = (&*meta["xesam:title"]).try_into().unwrap();
        let art_url: &str = (&*meta["mpris:artUrl"]).try_into().unwrap();
        let length: i64 = (&*meta["mpris:length"]).try_into().unwrap();
        let track_id: ObjectPath<'_> = (&*meta["mpris:trackid"]).try_into().unwrap();
        let artists: Vec<String> = meta["xesam:artist"].clone().try_into().unwrap();
        let album: &str = (&*meta["xesam:album"]).try_into().unwrap();

        assert_eq!(title, "Test Title");
        assert_eq!(art_url, "file:///tmp/cover.jpg");
        assert_eq!(length, 180_000_000_i64);
        assert!(track_id.as_str().starts_with("/io/github/bilimusic/track/"));
        assert_eq!(artists, vec!["Test Artist".to_string()]);
        assert_eq!(album, "Bilibili");
    }

    #[test]
    fn mpris_metadata_uses_part_title_as_album_when_present() {
        let mut track = mock_track("BV1xx");
        track.part_title = Some("Acoustic Ver.".into());
        let meta = build_mpris_metadata(&track, None);
        let album: &str = (&*meta["xesam:album"]).try_into().unwrap();
        assert_eq!(album, "Acoustic Ver.");
    }

    #[test]
    fn mpris_metadata_omits_art_url_when_missing_or_relative() {
        let track = mock_track("BV1xx");
        let none_meta = build_mpris_metadata(&track, None);
        assert!(!none_meta.contains_key("mpris:artUrl"));

        let rel_meta = build_mpris_metadata(&track, Some(Path::new("relative/cover.jpg")));
        assert!(!rel_meta.contains_key("mpris:artUrl"));
    }

    #[test]
    fn file_url_encodes_spaces_and_non_ascii_safely() {
        let url = path_to_file_url(Path::new("/tmp/my covers/封面 #1.jpg")).unwrap();
        assert_eq!(url, "file:///tmp/my%20covers/%E5%B0%81%E9%9D%A2%20%231.jpg");
        assert_eq!(
            path_to_file_url(Path::new("/tmp/cover.jpg")).as_deref(),
            Some("file:///tmp/cover.jpg")
        );
        assert!(path_to_file_url(Path::new("cover.jpg")).is_none());
    }

    #[test]
    fn track_object_path_sanitizes_and_is_injective() {
        let mut a = mock_track("BV1xx");
        a.id = TrackId::new("BV1-xx", "99_1");
        let mut b = mock_track("BV1xx");
        b.id = TrackId::new("BV1_xx", "99_1");

        let path_a = track_object_path(&a);
        let path_b = track_object_path(&b);
        assert_ne!(path_a, path_b);
        assert!(
            path_a
                .as_str()
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'/')
        );
        assert!(
            path_b
                .as_str()
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'/')
        );
        let _ = Value::from(path_a);
    }

    #[test]
    fn raise_command_spawns_arg_array_without_shell() {
        let cmd = vec![
            "ptyxis".into(),
            "--new-window".into(),
            "--".into(),
            "bilimusic".into(),
        ];
        let (prog, args) = split_terminal_cmd(&cmd).unwrap();
        assert_eq!(prog, "ptyxis");
        assert_eq!(args, &["--new-window", "--", "bilimusic"]);

        assert!(split_terminal_cmd(&[]).is_err());
        assert!(split_terminal_cmd(&["   ".into()]).is_err());
    }

    #[test]
    fn mpris_status_and_mode_mappings_match_spec() {
        assert_eq!(mpris_playback_status(PlaybackStatus::Playing), "Playing");
        assert_eq!(mpris_playback_status(PlaybackStatus::Buffering), "Playing");
        assert_eq!(mpris_playback_status(PlaybackStatus::Loading), "Playing");
        assert_eq!(mpris_playback_status(PlaybackStatus::Recovering), "Playing");
        assert_eq!(mpris_playback_status(PlaybackStatus::Paused), "Paused");
        assert_eq!(mpris_playback_status(PlaybackStatus::Idle), "Stopped");
        assert_eq!(mpris_playback_status(PlaybackStatus::Ended), "Stopped");
        assert_eq!(mpris_playback_status(PlaybackStatus::Error), "Stopped");

        assert_eq!(mpris_loop_status(PlayMode::Sequential), "None");
        assert_eq!(mpris_loop_status(PlayMode::Shuffle), "None");
        assert_eq!(mpris_loop_status(PlayMode::LoopOne), "Track");
        assert_eq!(mpris_loop_status(PlayMode::LoopAll), "Playlist");

        assert_eq!(
            apply_mpris_loop_status(PlayMode::Shuffle, "None").unwrap(),
            PlayMode::Shuffle
        );
        assert_eq!(
            apply_mpris_loop_status(PlayMode::LoopAll, "None").unwrap(),
            PlayMode::Sequential
        );
        assert_eq!(
            apply_mpris_loop_status(PlayMode::Sequential, "Track").unwrap(),
            PlayMode::LoopOne
        );
        assert_eq!(
            apply_mpris_loop_status(PlayMode::Sequential, "Playlist").unwrap(),
            PlayMode::LoopAll
        );
        assert!(apply_mpris_loop_status(PlayMode::Sequential, "Invalid").is_err());

        assert_eq!(
            apply_mpris_shuffle(PlayMode::Sequential, true),
            PlayMode::Shuffle
        );
        assert_eq!(
            apply_mpris_shuffle(PlayMode::Shuffle, false),
            PlayMode::Sequential
        );
        assert_eq!(
            apply_mpris_shuffle(PlayMode::LoopAll, false),
            PlayMode::LoopAll
        );
    }

    #[test]
    fn mpris_snapshot_diffs_only_changed_properties() {
        let base = MprisSnapshot::from_parts(&PlaybackState::default(), 0, None);
        assert!(base.diff_changed_properties(&base).is_empty());

        let mut next = base.clone();
        let track = mock_track("BV1xx");
        next.apply_queue_len(1);
        next.apply_state(&PlaybackState {
            status: PlaybackStatus::Playing,
            current_track: Some(track.clone()),
            current_index: Some(0),
            duration_ms: 180_000,
            volume: 0.75,
            play_mode: PlayMode::Shuffle,
            ..PlaybackState::default()
        });
        next.apply_metadata(Some(track), Some(PathBuf::from("/tmp/cover.jpg")));

        let diff = next.diff_changed_properties(&base);
        assert_eq!(diff.len(), 9);
        assert!(!diff.contains_key("LoopStatus"));
        assert!(diff.contains_key("PlaybackStatus"));
        assert!(diff.contains_key("Shuffle"));
        assert!(diff.contains_key("Volume"));
        assert!(diff.contains_key("CanGoNext"));
        assert!(diff.contains_key("CanGoPrevious"));
        assert!(diff.contains_key("CanPlay"));
        assert!(diff.contains_key("CanPause"));
        assert!(diff.contains_key("CanSeek"));
        assert!(diff.contains_key("Metadata"));
    }
}

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bilimusic_core::config::AppConfig;
use bilimusic_core::models::{
    AuthStatus, BiliCollection, FavFolder, ListeningStats, LyricsDocument, PageInfo, PlayMode,
    PlaybackState, Playlist, QrLoginInfo, QrPollStatus, Track,
    VisualizerFrame as VisualizerFrameModel,
};
use futures_lite::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use zbus::Connection;
use zbus::fdo::DBusProxy;

pub const CONTROL_BUS_NAME: &str = "io.github.bilimusic.Player";
pub const EXPECTED_PROTOCOL_VERSION: u32 = 2;

const SPAWN_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const SPAWN_RETRY_INTERVAL: Duration = Duration::from_millis(100);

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

#[derive(Clone, Debug)]
pub enum ClientEvent {
    StateChanged(PlaybackState),
    MetadataChanged {
        track: Option<Track>,
        cover_path: String,
    },
    QueueChanged {
        items: Vec<Track>,
        current_index: Option<usize>,
    },
    PlaylistChanged,
    LyricsChanged(Option<LyricsDocument>),
    VisualizerFrame(VisualizerFrameModel),
    LoginStateChanged(AuthStatus),
    SessionReplaced {
        target_bus_name: String,
    },
    ErrorOccurred {
        category: String,
        message: String,
    },
    DaemonLost,
    DaemonAppeared,
}

#[zbus::proxy(
    interface = "io.github.bilimusic.Control1",
    default_service = "io.github.bilimusic.Player",
    default_path = "/io/github/bilimusic/Player"
)]
pub trait Control1 {
    fn get_protocol_version(&self) -> zbus::Result<u32>;
    fn register_client(&self, multi: bool) -> zbus::Result<()>;
    fn unregister_client(&self) -> zbus::Result<()>;
    fn set_visualizer_active(&self, active: bool) -> zbus::Result<()>;
    fn get_state(&self) -> zbus::Result<String>;
    fn get_queue(&self) -> zbus::Result<String>;
    fn get_config(&self) -> zbus::Result<String>;
    fn update_config(&self, config_json: &str) -> zbus::Result<()>;
    fn play_track(&self, track_json: &str) -> zbus::Result<()>;
    fn play_tracks(&self, tracks_json: &str, start_index: u32) -> zbus::Result<()>;
    fn play_pause(&self) -> zbus::Result<()>;
    fn next(&self) -> zbus::Result<()>;
    fn previous(&self) -> zbus::Result<()>;
    fn seek(&self, position_ms: u64) -> zbus::Result<()>;
    fn set_volume(&self, volume: f64) -> zbus::Result<()>;
    fn set_play_mode(&self, mode: &str) -> zbus::Result<()>;
    fn enqueue(&self, track_json: &str) -> zbus::Result<u32>;
    fn remove_from_queue(&self, index: u32) -> zbus::Result<String>;
    fn move_queue_item(&self, from: u32, to: u32) -> zbus::Result<()>;
    fn clear_queue(&self) -> zbus::Result<()>;
    fn search(&self, keyword: &str, page: u32, page_size: u32) -> zbus::Result<String>;
    fn search_collections(&self, keyword: &str, page: u32) -> zbus::Result<String>;
    fn get_video_details(&self, bvid: &str) -> zbus::Result<String>;
    fn get_toplist(&self) -> zbus::Result<String>;
    fn get_region_rcmd(&self, page: u32, count: u32) -> zbus::Result<String>;
    fn get_fav_folders(&self) -> zbus::Result<String>;
    fn get_fav_items(&self, folder_json: &str, page: u32, page_size: u32) -> zbus::Result<String>;
    fn start_roam(&self, seed_bvid: &str) -> zbus::Result<String>;
    fn list_playlists(&self) -> zbus::Result<String>;
    fn create_playlist(&self, name: &str) -> zbus::Result<String>;
    fn delete_playlist(&self, playlist_id: i64) -> zbus::Result<()>;
    fn rename_playlist(&self, playlist_id: i64, new_name: &str) -> zbus::Result<String>;
    fn move_track_between_playlists(
        &self,
        from_playlist_id: i64,
        to_playlist_id: i64,
        track_json: &str,
    ) -> zbus::Result<bool>;
    fn list_saved_collections(&self) -> zbus::Result<String>;
    fn toggle_saved_collection(&self, collection_json: &str) -> zbus::Result<bool>;
    fn remove_saved_collection(&self, collection_id: &str) -> zbus::Result<bool>;
    fn get_playlist_tracks(&self, playlist_id: i64) -> zbus::Result<String>;
    fn add_to_playlist(&self, playlist_id: i64, track_json: &str) -> zbus::Result<bool>;
    fn remove_from_playlist(&self, playlist_id: i64, bvid: &str, cid: &str) -> zbus::Result<bool>;
    fn toggle_like(&self, track_json: &str) -> zbus::Result<bool>;
    fn get_history(&self, limit: u32) -> zbus::Result<String>;
    fn get_listening_stats(&self) -> zbus::Result<String>;
    fn get_lyrics(&self) -> zbus::Result<String>;
    fn set_lyric_offset(&self, offset_ms: i64) -> zbus::Result<()>;
    fn start_sms_login(&self, country_cid: &str, phone: &str) -> zbus::Result<String>;
    fn submit_sms_code(
        &self,
        country_cid: &str,
        phone: &str,
        code: &str,
        captcha_key: &str,
    ) -> zbus::Result<String>;
    fn get_auth_status(&self) -> zbus::Result<String>;
    fn start_qr_login(&self) -> zbus::Result<String>;
    fn poll_qr_login(&self, qrcode_key: &str) -> zbus::Result<String>;
    fn logout(&self) -> zbus::Result<()>;
    fn quit(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn state_changed(&self, state_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn metadata_changed(&self, track_json: &str, cover_path: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn queue_changed(&self, items_json: &str, current_index: i64) -> zbus::Result<()>;

    #[zbus(signal)]
    fn playlist_changed(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn lyrics_changed(&self, lyrics_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn visualizer_frame(&self, frame_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn login_state_changed(&self, status_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn session_replaced(&self, target_bus_name: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn error_occurred(&self, category: &str, message: &str) -> zbus::Result<()>;
}

pub fn play_mode_to_dbus_str(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Sequential => "sequential",
        PlayMode::LoopAll => "loop_all",
        PlayMode::LoopOne => "loop_one",
        PlayMode::Shuffle => "shuffle",
    }
}

pub fn daemon_binary_path() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("bilimusicd");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    Path::new("bilimusicd").to_path_buf()
}

fn spawn_daemon_detached() -> Result<(), String> {
    let bin = daemon_binary_path();
    let mut cmd = Command::new(&bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|err| format!("启动 {} 失败：{err}", bin.display()))
}

fn is_service_absent(err: &zbus::Error) -> bool {
    let msg = err.to_string();
    msg.contains("ServiceUnknown")
        || msg.contains("NameHasNoOwner")
        || msg.contains("UnknownObject")
}

#[derive(Clone)]
pub struct DaemonClient {
    connection: Connection,
    proxy: Control1Proxy<'static>,
    unique_name: String,
}

impl DaemonClient {
    pub async fn connect_existing() -> Result<Self, String> {
        let connection = Connection::session()
            .await
            .map_err(|err| format!("连接会话 D-Bus 失败：{err}"))?;
        Self::from_connection(connection).await
    }

    async fn from_connection(connection: Connection) -> Result<Self, String> {
        let proxy = Control1Proxy::builder(&connection)
            .build()
            .await
            .map_err(|err| format!("创建 Control1 代理失败：{err}"))?;
        let version = proxy
            .get_protocol_version()
            .await
            .map_err(|err| format!("后台服务不可用：{err}"))?;
        if version != EXPECTED_PROTOCOL_VERSION {
            return Err(format!(
                "协议版本不匹配：后台={version}，客户端={EXPECTED_PROTOCOL_VERSION}"
            ));
        }
        let unique_name = connection
            .unique_name()
            .map(|n| n.as_str().to_string())
            .unwrap_or_default();
        Ok(Self {
            connection,
            proxy,
            unique_name,
        })
    }

    pub async fn connect_or_spawn() -> Result<Self, String> {
        let connection = Connection::session()
            .await
            .map_err(|err| format!("连接会话 D-Bus 失败：{err}"))?;
        let proxy = Control1Proxy::builder(&connection)
            .build()
            .await
            .map_err(|err| format!("创建 Control1 代理失败：{err}"))?;

        match proxy.get_protocol_version().await {
            Ok(EXPECTED_PROTOCOL_VERSION) => {
                let unique_name = connection
                    .unique_name()
                    .map(|n| n.as_str().to_string())
                    .unwrap_or_default();
                return Ok(Self {
                    connection,
                    proxy,
                    unique_name,
                });
            }
            Ok(version) => {
                return Err(format!(
                    "协议版本不匹配：后台={version}，客户端={EXPECTED_PROTOCOL_VERSION}"
                ));
            }
            Err(err) if !is_service_absent(&err) => {
                return Err(format!("无法连接 {CONTROL_BUS_NAME}：{err}"));
            }
            Err(_) => {}
        }

        spawn_daemon_detached()?;

        let deadline = Instant::now() + SPAWN_CONNECT_TIMEOUT;
        let mut last_err = String::from("等待 bilimusicd 就绪超时");
        while Instant::now() < deadline {
            tokio::time::sleep(SPAWN_RETRY_INTERVAL).await;
            match proxy.get_protocol_version().await {
                Ok(EXPECTED_PROTOCOL_VERSION) => {
                    let unique_name = connection
                        .unique_name()
                        .map(|n| n.as_str().to_string())
                        .unwrap_or_default();
                    return Ok(Self {
                        connection,
                        proxy,
                        unique_name,
                    });
                }
                Ok(version) => {
                    return Err(format!(
                        "协议版本不匹配：后台={version}，客户端={EXPECTED_PROTOCOL_VERSION}"
                    ));
                }
                Err(err) => last_err = err.to_string(),
            }
        }
        Err(format!(
            "bilimusicd 在 3 秒内未就绪：{last_err}"
        ))
    }

    pub fn unique_name(&self) -> &str {
        &self.unique_name
    }

    /// Always registers the client BEFORE activating the visualizer stream.
    pub async fn register_and_subscribe(&self, multi: bool) -> Result<(), String> {
        self.proxy
            .register_client(multi)
            .await
            .map_err(|err| format!("注册客户端失败：{err}"))?;
        let _ = self.proxy.set_visualizer_active(false).await;
        Ok(())
    }

    pub async fn detach(&self) {
        let _ = self.proxy.set_visualizer_active(false).await;
        let _ = self.proxy.unregister_client().await;
    }

    pub async fn get_state(&self) -> Result<PlaybackState, String> {
        let json = self
            .proxy
            .get_state()
            .await
            .map_err(|err| format!("获取播放状态失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("播放状态解析失败：{err}"))
    }

    pub async fn get_queue(&self) -> Result<Vec<Track>, String> {
        let json = self
            .proxy
            .get_queue()
            .await
            .map_err(|err| format!("获取播放队列失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("播放队列解析失败：{err}"))
    }

    pub async fn get_config(&self) -> Result<AppConfig, String> {
        let json = self
            .proxy
            .get_config()
            .await
            .map_err(|err| format!("获取配置失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("配置解析失败：{err}"))
    }

    pub async fn update_config(&self, config: &AppConfig) -> Result<(), String> {
        let json = serde_json::to_string(config)
            .map_err(|err| format!("序列化配置失败：{err}"))?;
        self.proxy
            .update_config(&json)
            .await
            .map_err(|err| format!("保存配置失败：{err}"))
    }

    pub async fn play_track(&self, track: &Track) -> Result<(), String> {
        let json =
            serde_json::to_string(track).map_err(|err| format!("序列化曲目失败：{err}"))?;
        self.proxy
            .play_track(&json)
            .await
            .map_err(|err| format!("播放曲目失败：{err}"))
    }

    pub async fn play_tracks(&self, tracks: &[Track], start_index: usize) -> Result<(), String> {
        let json =
            serde_json::to_string(tracks).map_err(|err| format!("序列化合集曲目失败：{err}"))?;
        let idx = u32::try_from(start_index).unwrap_or(0);
        self.proxy
            .play_tracks(&json, idx)
            .await
            .map_err(|err| format!("播放合集失败：{err}"))
    }

    pub async fn play_pause(&self) -> Result<(), String> {
        self.proxy
            .play_pause()
            .await
            .map_err(|err| format!("切换播放/暂停失败：{err}"))
    }

    pub async fn next(&self) -> Result<(), String> {
        self.proxy
            .next()
            .await
            .map_err(|err| format!("切换下一首失败：{err}"))
    }

    pub async fn previous(&self) -> Result<(), String> {
        self.proxy
            .previous()
            .await
            .map_err(|err| format!("切换上一首失败：{err}"))
    }

    pub async fn seek(&self, position_ms: u64) -> Result<(), String> {
        self.proxy
            .seek(position_ms)
            .await
            .map_err(|err| format!("调整进度失败：{err}"))
    }

    pub async fn set_volume(&self, volume: f64) -> Result<(), String> {
        self.proxy
            .set_volume(volume)
            .await
            .map_err(|err| format!("调整音量失败：{err}"))
    }

    pub async fn set_play_mode(&self, mode: PlayMode) -> Result<(), String> {
        self.proxy
            .set_play_mode(play_mode_to_dbus_str(mode))
            .await
            .map_err(|err| format!("切换播放模式失败：{err}"))
    }

    pub async fn enqueue(&self, track: &Track) -> Result<u32, String> {
        let json =
            serde_json::to_string(track).map_err(|err| format!("序列化曲目失败：{err}"))?;
        self.proxy
            .enqueue(&json)
            .await
            .map_err(|err| format!("加入队列失败：{err}"))
    }

    pub async fn remove_from_queue(&self, index: usize) -> Result<Track, String> {
        let idx = u32::try_from(index).map_err(|_| "队列索引超出范围".to_string())?;
        let json = self
            .proxy
            .remove_from_queue(idx)
            .await
            .map_err(|err| format!("移出队列失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("曲目数据解析失败：{err}"))
    }

    pub async fn move_queue_item(&self, from: usize, to: usize) -> Result<(), String> {
        let from_u32 = u32::try_from(from).map_err(|_| "源索引超出范围".to_string())?;
        let to_u32 = u32::try_from(to).map_err(|_| "目标索引超出范围".to_string())?;
        self.proxy
            .move_queue_item(from_u32, to_u32)
            .await
            .map_err(|err| format!("移动队列项失败：{err}"))
    }

    pub async fn clear_queue(&self) -> Result<(), String> {
        self.proxy
            .clear_queue()
            .await
            .map_err(|err| format!("清空队列失败：{err}"))
    }

    pub async fn search(&self, keyword: &str, page: u32, page_size: u32) -> Result<Vec<Track>, String> {
        let json = self
            .proxy
            .search(keyword, page, page_size)
            .await
            .map_err(|err| format!("搜索失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("搜索结果解析失败：{err}"))
    }

    pub async fn search_collections(
        &self,
        keyword: &str,
        page: u32,
    ) -> Result<Vec<BiliCollection>, String> {
        let json = self
            .proxy
            .search_collections(keyword, page)
            .await
            .map_err(|err| format!("搜索合集失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("合集数据解析失败：{err}"))
    }

    pub async fn get_video_details(&self, bvid: &str) -> Result<VideoDetails, String> {
        let json = self
            .proxy
            .get_video_details(bvid)
            .await
            .map_err(|err| format!("获取视频分集失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("视频分集数据解析失败：{err}"))
    }

    pub async fn get_toplist(&self) -> Result<Vec<Track>, String> {
        let json = self
            .proxy
            .get_toplist()
            .await
            .map_err(|err| format!("获取热歌榜失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("热歌榜数据解析失败：{err}"))
    }

    pub async fn get_region_rcmd(&self, page: u32, count: u32) -> Result<Vec<Track>, String> {
        let json = self
            .proxy
            .get_region_rcmd(page, count)
            .await
            .map_err(|err| format!("获取音乐区推荐失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("推荐数据解析失败：{err}"))
    }

    pub async fn get_fav_folders(&self) -> Result<Vec<FavFolder>, String> {
        let json = self
            .proxy
            .get_fav_folders()
            .await
            .map_err(|err| format!("获取收藏夹列表失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("收藏夹数据解析失败：{err}"))
    }

    pub async fn get_fav_items(
        &self,
        folder: &FavFolder,
        page: u32,
        page_size: u32,
    ) -> Result<FavItemsPage, String> {
        let folder_json =
            serde_json::to_string(folder).map_err(|err| format!("序列化收藏夹失败：{err}"))?;
        let json = self
            .proxy
            .get_fav_items(&folder_json, page, page_size)
            .await
            .map_err(|err| format!("获取收藏夹内容失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("收藏夹内容解析失败：{err}"))
    }

    pub async fn start_roam(&self, seed_bvid: &str) -> Result<Vec<Track>, String> {
        let json = self
            .proxy
            .start_roam(seed_bvid)
            .await
            .map_err(|err| format!("开启无限漫游失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("漫游数据解析失败：{err}"))
    }

    pub async fn list_playlists(&self) -> Result<Vec<Playlist>, String> {
        let json = self
            .proxy
            .list_playlists()
            .await
            .map_err(|err| format!("获取本地歌单失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("歌单数据解析失败：{err}"))
    }

    pub async fn create_playlist(&self, name: &str) -> Result<Playlist, String> {
        let json = self
            .proxy
            .create_playlist(name)
            .await
            .map_err(|err| format!("新建歌单失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("新建歌单结果解析失败：{err}"))
    }

    pub async fn delete_playlist(&self, playlist_id: i64) -> Result<(), String> {
        self.proxy
            .delete_playlist(playlist_id)
            .await
            .map_err(|err| format!("删除歌单失败：{err}"))
    }

    pub async fn rename_playlist(
        &self,
        playlist_id: i64,
        new_name: &str,
    ) -> Result<Playlist, String> {
        let json = self
            .proxy
            .rename_playlist(playlist_id, new_name)
            .await
            .map_err(|err| format!("重命名歌单失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("重命名结果解析失败：{err}"))
    }

    pub async fn move_track_between_playlists(
        &self,
        from_playlist_id: i64,
        to_playlist_id: i64,
        track: &Track,
    ) -> Result<bool, String> {
        let json =
            serde_json::to_string(track).map_err(|err| format!("序列化曲目失败：{err}"))?;
        self.proxy
            .move_track_between_playlists(from_playlist_id, to_playlist_id, &json)
            .await
            .map_err(|err| format!("移动歌曲失败：{err}"))
    }

    pub async fn list_saved_collections(&self) -> Result<Vec<BiliCollection>, String> {
        let json = self
            .proxy
            .list_saved_collections()
            .await
            .map_err(|err| format!("获取收藏合集失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("收藏合集数据解析失败：{err}"))
    }

    pub async fn toggle_saved_collection(
        &self,
        collection: &BiliCollection,
    ) -> Result<bool, String> {
        let json =
            serde_json::to_string(collection).map_err(|err| format!("序列化合集失败：{err}"))?;
        self.proxy
            .toggle_saved_collection(&json)
            .await
            .map_err(|err| format!("更新收藏合集失败：{err}"))
    }

    pub async fn remove_saved_collection(&self, collection_id: &str) -> Result<bool, String> {
        self.proxy
            .remove_saved_collection(collection_id)
            .await
            .map_err(|err| format!("取消收藏合集失败：{err}"))
    }

    pub async fn get_playlist_tracks(&self, playlist_id: i64) -> Result<Vec<Track>, String> {
        let json = self
            .proxy
            .get_playlist_tracks(playlist_id)
            .await
            .map_err(|err| format!("获取歌单曲目失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("歌单曲目解析失败：{err}"))
    }

    pub async fn add_to_playlist(&self, playlist_id: i64, track: &Track) -> Result<bool, String> {
        let track_json =
            serde_json::to_string(track).map_err(|err| format!("序列化曲目失败：{err}"))?;
        self.proxy
            .add_to_playlist(playlist_id, &track_json)
            .await
            .map_err(|err| format!("添加到歌单失败：{err}"))
    }

    pub async fn remove_from_playlist(
        &self,
        playlist_id: i64,
        bvid: &str,
        cid: &str,
    ) -> Result<bool, String> {
        self.proxy
            .remove_from_playlist(playlist_id, bvid, cid)
            .await
            .map_err(|err| format!("从歌单移除失败：{err}"))
    }

    pub async fn toggle_like(&self, track: &Track) -> Result<bool, String> {
        let track_json =
            serde_json::to_string(track).map_err(|err| format!("序列化曲目失败：{err}"))?;
        self.proxy
            .toggle_like(&track_json)
            .await
            .map_err(|err| format!("切换喜欢状态失败：{err}"))
    }

    pub async fn get_history(&self, limit: u32) -> Result<Vec<Track>, String> {
        let json = self
            .proxy
            .get_history(limit)
            .await
            .map_err(|err| format!("获取最近播放失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("历史记录解析失败：{err}"))
    }

    pub async fn get_listening_stats(&self) -> Result<ListeningStats, String> {
        let json = self
            .proxy
            .get_listening_stats()
            .await
            .map_err(|err| format!("获取听歌排行失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("听歌排行解析失败：{err}"))
    }

    pub async fn get_lyrics(&self) -> Result<Option<LyricsDocument>, String> {
        let json = self
            .proxy
            .get_lyrics()
            .await
            .map_err(|err| format!("获取歌词失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("歌词数据解析失败：{err}"))
    }

    pub async fn set_lyric_offset(&self, offset_ms: i64) -> Result<(), String> {
        self.proxy
            .set_lyric_offset(offset_ms)
            .await
            .map_err(|err| format!("调整歌词偏移失败：{err}"))
    }

    pub async fn start_sms_login(&self, country_cid: &str, phone: &str) -> Result<String, String> {
        self.proxy
            .start_sms_login(country_cid, phone)
            .await
            .map_err(|err| format!("发送短信验证码失败：{err}"))
    }

    pub async fn submit_sms_code(
        &self,
        country_cid: &str,
        phone: &str,
        code: &str,
        captcha_key: &str,
    ) -> Result<AuthStatus, String> {
        let json = self
            .proxy
            .submit_sms_code(country_cid, phone, code, captcha_key)
            .await
            .map_err(|err| format!("短信登录验证失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("登录状态解析失败：{err}"))
    }

    pub async fn get_auth_status(&self) -> Result<AuthStatus, String> {
        let json = self
            .proxy
            .get_auth_status()
            .await
            .map_err(|err| format!("获取登录状态失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("登录状态解析失败：{err}"))
    }

    pub async fn start_qr_login(&self) -> Result<QrLoginInfo, String> {
        let json = self
            .proxy
            .start_qr_login()
            .await
            .map_err(|err| format!("获取登录二维码失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("二维码数据解析失败：{err}"))
    }

    pub async fn poll_qr_login(&self, qrcode_key: &str) -> Result<QrPollStatus, String> {
        let json = self
            .proxy
            .poll_qr_login(qrcode_key)
            .await
            .map_err(|err| format!("轮询扫码状态失败：{err}"))?;
        serde_json::from_str(&json).map_err(|err| format!("扫码状态解析失败：{err}"))
    }

    pub async fn logout(&self) -> Result<(), String> {
        self.proxy
            .logout()
            .await
            .map_err(|err| format!("退出登录失败：{err}"))
    }

    pub async fn quit(&self) -> Result<(), String> {
        self.proxy
            .quit()
            .await
            .map_err(|err| format!("停止后台服务失败：{err}"))
    }

    pub async fn spawn_signal_pump(
        &self,
        tx: mpsc::UnboundedSender<ClientEvent>,
    ) -> Result<JoinHandle<()>, String> {
        let mut state_stream = self
            .proxy
            .receive_state_changed()
            .await
            .map_err(|err| format!("订阅 StateChanged 失败：{err}"))?;
        let mut metadata_stream = self
            .proxy
            .receive_metadata_changed()
            .await
            .map_err(|err| format!("订阅 MetadataChanged 失败：{err}"))?;
        let mut queue_stream = self
            .proxy
            .receive_queue_changed()
            .await
            .map_err(|err| format!("订阅 QueueChanged 失败：{err}"))?;
        let mut playlist_stream = self
            .proxy
            .receive_playlist_changed()
            .await
            .map_err(|err| format!("订阅 PlaylistChanged 失败：{err}"))?;
        let mut lyrics_stream = self
            .proxy
            .receive_lyrics_changed()
            .await
            .map_err(|err| format!("订阅 LyricsChanged 失败：{err}"))?;
        let mut vis_stream = self
            .proxy
            .receive_visualizer_frame()
            .await
            .map_err(|err| format!("订阅 VisualizerFrame 失败：{err}"))?;
        let mut login_stream = self
            .proxy
            .receive_login_state_changed()
            .await
            .map_err(|err| format!("订阅 LoginStateChanged 失败：{err}"))?;
        let mut replaced_stream = self
            .proxy
            .receive_session_replaced()
            .await
            .map_err(|err| format!("订阅 SessionReplaced 失败：{err}"))?;
        let mut error_stream = self
            .proxy
            .receive_error_occurred()
            .await
            .map_err(|err| format!("订阅 ErrorOccurred 失败：{err}"))?;
        let dbus_proxy = DBusProxy::new(&self.connection)
            .await
            .map_err(|err| format!("创建 DBusProxy 失败：{err}"))?;
        let mut owner_stream = dbus_proxy
            .receive_name_owner_changed()
            .await
            .map_err(|err| format!("订阅 NameOwnerChanged 失败：{err}"))?;

        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    sig = state_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if let Ok(state) = serde_json::from_str::<PlaybackState>(args.state_json()) {
                                if tx.send(ClientEvent::StateChanged(state)).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    sig = metadata_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if let Ok(track) = serde_json::from_str::<Option<Track>>(args.track_json()) {
                                if tx.send(ClientEvent::MetadataChanged {
                                    track,
                                    cover_path: args.cover_path().to_string(),
                                }).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    sig = queue_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if let Ok(items) = serde_json::from_str::<Vec<Track>>(args.items_json()) {
                                let current_index = usize::try_from(*args.current_index()).ok();
                                if tx.send(ClientEvent::QueueChanged { items, current_index }).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    sig = playlist_stream.next() => {
                        let Some(_sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if tx.send(ClientEvent::PlaylistChanged).is_err() {
                            break;
                        }
                    }
                    sig = lyrics_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if let Ok(lyrics) = serde_json::from_str::<Option<LyricsDocument>>(args.lyrics_json()) {
                                if tx.send(ClientEvent::LyricsChanged(lyrics)).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    sig = vis_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if let Ok(frame) = serde_json::from_str::<VisualizerFrameModel>(args.frame_json()) {
                                if tx.send(ClientEvent::VisualizerFrame(frame)).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    sig = login_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if let Ok(status) = serde_json::from_str::<AuthStatus>(args.status_json()) {
                                if tx.send(ClientEvent::LoginStateChanged(status)).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    sig = replaced_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if tx.send(ClientEvent::SessionReplaced {
                                target_bus_name: args.target_bus_name().to_string(),
                            }).is_err() {
                                break;
                            }
                        }
                    }
                    sig = error_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if tx.send(ClientEvent::ErrorOccurred {
                                category: args.category().to_string(),
                                message: args.message().to_string(),
                            }).is_err() {
                                break;
                            }
                        }
                    }
                    sig = owner_stream.next() => {
                        let Some(sig) = sig else {
                            let _ = tx.send(ClientEvent::DaemonLost);
                            break;
                        };
                        if let Ok(args) = sig.args() {
                            if args.name().as_str() == CONTROL_BUS_NAME {
                                let new_owner = args.new_owner().as_ref().map(|n| n.as_str()).unwrap_or("");
                                let event = if new_owner.is_empty() {
                                    ClientEvent::DaemonLost
                                } else {
                                    ClientEvent::DaemonAppeared
                                };
                                if tx.send(event).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_mode_strings_match_control1_snake_case_contract() {
        assert_eq!(play_mode_to_dbus_str(PlayMode::Sequential), "sequential");
        assert_eq!(play_mode_to_dbus_str(PlayMode::LoopAll), "loop_all");
        assert_eq!(play_mode_to_dbus_str(PlayMode::LoopOne), "loop_one");
        assert_eq!(play_mode_to_dbus_str(PlayMode::Shuffle), "shuffle");
    }

    #[test]
    fn video_details_matches_daemon_json_shape() {
        let raw = r#"{"track":{"id":{"bvid":"BV1xx","cid":"123"},"title":"Test","artist":{"id":"42","name":"Up"},"duration_secs":90,"cover_url":"","page_count":2,"part_title":"P1"},"pages":[{"page":1,"cid":"123","part":"P1","duration_secs":90}]}"#;
        let parsed: VideoDetails = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.track.id.bvid, "BV1xx");
        assert_eq!(parsed.pages.len(), 1);
    }

    #[test]
    fn protocol_version_is_two() {
        assert_eq!(EXPECTED_PROTOCOL_VERSION, 2);
    }

    #[test]
    fn fav_items_page_and_optional_lyrics_match_daemon_json_shape() {
        let raw_page = r#"{"items":[{"id":{"bvid":"BV1fav","cid":"99"},"title":"Fav","artist":{"id":"1","name":"Up"},"duration_secs":120,"cover_url":"","page_count":1,"part_title":null}],"has_more":true}"#;
        let page: FavItemsPage = serde_json::from_str(raw_page).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id.bvid, "BV1fav");
        assert!(page.has_more);

        let none_lyrics: Option<LyricsDocument> = serde_json::from_str("null").unwrap();
        assert!(none_lyrics.is_none());

        let raw_lyrics = r#"{"source":"网易云音乐","lines":[{"time_ms":500,"text":"Hello","translation":"你好"}],"offset_ms":-200}"#;
        let some_lyrics: Option<LyricsDocument> = serde_json::from_str(raw_lyrics).unwrap();
        assert_eq!(some_lyrics.unwrap().offset_ms, -200);
    }
}

mod app;
mod client;
pub mod cover_art;
pub mod kitty_gfx;
pub mod pixel_deck;
mod qr_widget;
mod ui;
mod visualizer;

use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use bilitune_core::config::AppConfig;
use bilitune_core::models::{
    AuthStatus, BiliCollection, FavFolder, ListeningStats, LyricsDocument, PageInfo, Playlist,
    QrLoginInfo, QrPollStatus, Track, TrackId,
};
use bilitune_core::storage::LIKED_PLAYLIST_ID;
use clap::{Parser, Subcommand};
use crossterm::event::{DisableMouseCapture, EnableMouseCapture, Event, EventStream};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode, enable_raw_mode,
};
use futures_lite::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::app::{
    Action, App, FAV_PAGE_SIZE, HISTORY_LIMIT, LibraryTab, REGION_RCMD_COUNT, SEARCH_PAGE_SIZE,
    View,
};
use crate::client::{ClientEvent, DaemonClient, FavItemsPage};

const TICK_INTERVAL: Duration = Duration::from_millis(50);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);
const FAV_IMPORT_MAX_PAGES: u32 = 10;

#[derive(Debug, Parser)]
#[command(name = "bilitune", about = "哔哩哔哩 Linux/GNOME 原生终端音乐播放器")]
struct Cli {
    /// 允许同时开启多个 TUI 窗口，不替换已有会话
    #[arg(long)]
    multi: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 播放或暂停当前曲目
    Toggle,
    /// 切换到下一首
    Next,
    /// 返回上一首
    Prev,
    /// 查看当前播放状态
    Status,
    /// 停止后台 bilituned 守护进程
    Quit,
}

enum AsyncResult {
    SearchDone {
        req_id: u64,
        res: Result<Vec<Track>, String>,
    },
    SearchCollectionsDone {
        req_id: u64,
        res: Result<Vec<BiliCollection>, String>,
    },
    VideoDetailsDone {
        res: Result<(Track, Vec<PageInfo>), String>,
    },
    ToplistDone(Result<Vec<Track>, String>),
    RegionRcmdDone {
        page: u32,
        res: Result<Vec<Track>, String>,
    },
    FavFoldersDone(Result<Vec<FavFolder>, String>),
    FavItemsDone {
        folder_id: i64,
        page: u32,
        res: Result<FavItemsPage, String>,
    },
    PlaylistsLoaded(Result<Vec<Playlist>, String>),
    PlaylistTracksLoaded {
        playlist_id: i64,
        res: Result<Vec<Track>, String>,
    },
    AllPlaylistTracksLoaded(Vec<(i64, String, Vec<Track>)>),
    SavedCollectionsLoaded(Result<Vec<BiliCollection>, String>),
    CollectionSaveToggled {
        collection_id: String,
        title: String,
        res: Result<bool, String>,
    },
    LikeToggled {
        track_id: TrackId,
        res: Result<bool, String>,
    },
    HistoryLoaded(Result<Vec<Track>, String>),
    ListeningStatsLoaded(Result<ListeningStats, String>),
    LyricsLoaded(Result<Option<LyricsDocument>, String>),
    SmsCodeSent {
        req_id: u64,
        res: Result<String, String>,
    },
    SmsLoginDone {
        req_id: u64,
        res: Result<AuthStatus, String>,
    },
    QrGenerated {
        req_id: u64,
        res: Result<QrLoginInfo, String>,
    },
    QrPolled {
        req_id: u64,
        res: Result<QrPollStatus, String>,
    },
    Toast {
        message: String,
        is_error: bool,
    },
    ConfigSaved {
        res: Result<(), String>,
    },
    PositionSynced(bilitune_core::models::PlaybackState),
    ReconnectDone(Result<ConnectedSession, String>),
}

struct ConnectedSession {
    client: DaemonClient,
    signal_task: JoinHandle<()>,
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            SetTitle("BiliTune"),
            LeaveAlternateScreen,
            DisableMouseCapture
        );
        let _ = self.terminal.show_cursor();
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            SetTitle("BiliTune"),
            LeaveAlternateScreen,
            DisableMouseCapture
        );
        prev(info);
    }));
}

pub(crate) fn format_window_title(playback: &bilitune_core::models::PlaybackState) -> String {
    match (playback.status, playback.current_track.as_ref()) {
        (bilitune_core::models::PlaybackStatus::Playing, Some(track)) => {
            format!("♪ {} — {} · BiliTune", track.title, track.artist.name)
        }
        (bilitune_core::models::PlaybackStatus::Paused, Some(track)) => {
            format!("❚❚ {} — {} · BiliTune", track.title, track.artist.name)
        }
        _ => "BiliTune".to_string(),
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Some(cmd) => run_cli_command(cmd).await,
        None => run_tui(cli.multi).await,
    };
    if let Err(err) = result {
        eprintln!("bilitune: {err}");
        std::process::exit(1);
    }
}

async fn run_cli_command(command: Command) -> Result<(), String> {
    let client = DaemonClient::connect_existing().await?;
    match command {
        Command::Toggle => client.play_pause().await,
        Command::Next => client.next().await,
        Command::Prev => client.previous().await,
        Command::Quit => client.quit().await,
        Command::Status => {
            let state = client.get_state().await?;
            let title = state
                .current_track
                .as_ref()
                .map(|t| format!("{} - {}", t.title, t.artist.name))
                .unwrap_or_else(|| "暂无播放曲目".into());
            let pos = state.position_ms / 1000;
            let dur = state.duration_ms / 1000;
            let status_str = match state.status {
                bilitune_core::models::PlaybackStatus::Idle => "空闲",
                bilitune_core::models::PlaybackStatus::Loading => "加载中",
                bilitune_core::models::PlaybackStatus::Playing => "播放中",
                bilitune_core::models::PlaybackStatus::Paused => "已暂停",
                bilitune_core::models::PlaybackStatus::Buffering => "缓冲中",
                bilitune_core::models::PlaybackStatus::Recovering => "恢复中",
                bilitune_core::models::PlaybackStatus::Ended => "已播完",
                bilitune_core::models::PlaybackStatus::Error => "播放出错",
            };
            println!(
                "{} | {} | {:02}:{:02}/{:02}:{:02} | 音量 {}% | {}",
                status_str,
                title,
                pos / 60,
                pos % 60,
                dur / 60,
                dur % 60,
                (state.volume * 100.0).round() as u32,
                crate::app::play_mode_label(state.play_mode)
            );
            Ok(())
        }
    }
}

async fn establish_session(
    client: DaemonClient,
    multi: bool,
    signal_tx: mpsc::UnboundedSender<ClientEvent>,
) -> Result<ConnectedSession, String> {
    // Subscribe to D-Bus signals BEFORE RegisterClient so SessionReplaced cannot race past us.
    let signal_task = client.spawn_signal_pump(signal_tx).await?;
    // Always register client BEFORE activating visualizer stream.
    if let Err(err) = client.register_and_subscribe(multi).await {
        signal_task.abort();
        return Err(err);
    }
    Ok(ConnectedSession {
        client,
        signal_task,
    })
}

async fn sync_initial_state(client: &DaemonClient, app: &mut App) {
    if let Ok(cfg) = client.get_config().await {
        app.apply_config(cfg);
    }
    if let Ok(state) = client.get_state().await {
        app.apply_playback_state(state);
    }
    if let Ok(queue) = client.get_queue().await {
        app.queue = queue;
    }
    if let Ok(auth) = client.get_auth_status().await {
        app.auth_status = auth;
    }
    if let Ok(lyrics) = client.get_lyrics().await {
        app.lyrics = lyrics;
    }
    if let Ok(playlists) = client.list_playlists().await {
        let mut custom_entries = Vec::new();
        for pl in playlists.iter().filter(|p| !p.is_builtin_liked) {
            if let Ok(tracks) = client.get_playlist_tracks(pl.id).await {
                custom_entries.push((pl.id, pl.name.clone(), tracks));
            }
        }
        app.apply_playlists(Ok(playlists));
        app.apply_all_playlist_tracks(custom_entries);
    }
    if let Ok(liked) = client.get_playlist_tracks(LIKED_PLAYLIST_ID).await {
        app.apply_liked_tracks(Ok(liked));
    }
    if let Ok(cols) = client.list_saved_collections().await {
        app.apply_saved_collections(Ok(cols));
    }
    if let Ok(history) = client.get_history(200).await {
        app.apply_history(Ok(history));
    }
}

fn spawn_playlist_refresh(
    client: DaemonClient,
    active_playlist_id: Option<i64>,
    tx: mpsc::UnboundedSender<AsyncResult>,
) {
    tokio::spawn(async move {
        let lists_res = client.list_playlists().await;
        if let Ok(lists) = &lists_res {
            let mut custom_entries = Vec::new();
            for pl in lists.iter().filter(|p| !p.is_builtin_liked) {
                if let Ok(tracks) = client.get_playlist_tracks(pl.id).await {
                    custom_entries.push((pl.id, pl.name.clone(), tracks));
                }
            }
            let _ = tx.send(AsyncResult::AllPlaylistTracksLoaded(custom_entries));
        }
        let _ = tx.send(AsyncResult::PlaylistsLoaded(lists_res));
        let liked_res = client.get_playlist_tracks(LIKED_PLAYLIST_ID).await;
        let _ = tx.send(AsyncResult::PlaylistTracksLoaded {
            playlist_id: LIKED_PLAYLIST_ID,
            res: liked_res,
        });
        let cols_res = client.list_saved_collections().await;
        let _ = tx.send(AsyncResult::SavedCollectionsLoaded(cols_res));
        if let Some(pid) = active_playlist_id.filter(|&id| id != LIKED_PLAYLIST_ID) {
            let tracks_res = client.get_playlist_tracks(pid).await;
            let _ = tx.send(AsyncResult::PlaylistTracksLoaded {
                playlist_id: pid,
                res: tracks_res,
            });
        }
    });
}

enum ExitReason {
    Detach,
    QuitDaemon,
    SessionReplaced,
}

async fn run_tui(multi: bool) -> Result<(), String> {
    let initial_client = DaemonClient::connect_or_spawn().await?;
    let (signal_tx, mut signal_rx) = mpsc::unbounded_channel::<ClientEvent>();
    let (async_tx, mut async_rx) = mpsc::unbounded_channel::<AsyncResult>();

    let session = establish_session(initial_client, multi, signal_tx.clone()).await?;
    let mut active_client = Some(session.client);
    let mut signal_task = Some(session.signal_task);

    let mut app = App::new(AppConfig::default());
    let mut kitty = kitty_gfx::KittyOverlayManager::new(kitty_gfx::is_kitty_graphics_supported());
    app.kitty_graphics = kitty.is_enabled();
    if let Some(client) = &active_client {
        sync_initial_state(client, &mut app).await;
        let init_action = app.auto_load_current_view();
        dispatch_action(init_action, client.clone(), &app, async_tx.clone());
    }

    install_panic_hook();
    let mut guard = TerminalGuard::enter().map_err(|err| format!("terminal init failed: {err}"))?;
    let mut events = EventStream::new();
    let mut ticker = tokio::time::interval(TICK_INTERVAL);
    let mut last_reconnect_attempt = Instant::now();
    let mut last_position_sync = Instant::now();
    let mut last_window_title = String::new();
    let mut reconnecting = false;

    let exit_reason = loop {
        let window_title = format_window_title(&app.playback);
        if window_title != last_window_title {
            let _ = execute!(guard.terminal.backend_mut(), SetTitle(&window_title));
            last_window_title = window_title;
        }
        guard
            .terminal
            .draw(|f| ui::render(f, &mut app))
            .map_err(|err| format!("render failed: {err}"))?;
        if let Ok(sz) = guard.terminal.size() {
            let term_rect = ratatui::layout::Rect::new(0, 0, sz.width, sz.height);
            let _ = kitty.sync(guard.terminal.backend_mut(), &mut app, term_rect);
        }

        tokio::select! {
            maybe_event = events.next() => {
                let Some(Ok(ev)) = maybe_event else {
                    break ExitReason::Detach;
                };
                let area = guard.terminal.size()
                    .map(|s| ratatui::layout::Rect::new(0, 0, s.width, s.height))
                    .unwrap_or_default();
                let action = match ev {
                    Event::Key(key) => app.handle_key(key),
                    Event::Mouse(mouse) => app.handle_mouse(mouse, area),
                    Event::Resize(_, _) => Action::None,
                    _ => Action::None,
                };
                match action {
                    Action::Detach => break ExitReason::Detach,
                    Action::QuitDaemon => break ExitReason::QuitDaemon,
                    other => {
                        if let Some(client) = &active_client {
                            dispatch_action(other, client.clone(), &app, async_tx.clone());
                        } else if other != Action::None {
                            app.set_toast("已与后台服务断开连接...", true);
                        }
                    }
                }
            }
            maybe_sig = signal_rx.recv() => {
                let Some(sig) = maybe_sig else {
                    continue;
                };
                match sig {
                    ClientEvent::SessionReplaced { target_bus_name } => {
                        let mine = active_client
                            .as_ref()
                            .is_some_and(|c| c.unique_name() == target_bus_name);
                        if mine {
                            break ExitReason::SessionReplaced;
                        }
                    }
                    ClientEvent::DaemonLost => {
                        app.connected = false;
                        active_client = None;
                        let _ = kitty.clear(guard.terminal.backend_mut());
    if let Some(task) = signal_task.take() {
                            task.abort();
                        }
                        last_reconnect_attempt = Instant::now() - RECONNECT_INTERVAL;
                    }
                    ClientEvent::PlaylistChanged => {
                        if let Some(client) = &active_client {
                            let active_pid = app.playlist_active.as_ref().map(|p| p.id);
                            spawn_playlist_refresh(client.clone(), active_pid, async_tx.clone());
                        }
                    }
                    ClientEvent::LoginStateChanged(status) => {
                        let logged_in = status.logged_in;
                        app.apply_signal(ClientEvent::LoginStateChanged(status));
                        if logged_in
                            && app.view == View::Library
                            && app.library_tab == LibraryTab::Favorites
                            && app.fav_folders.is_empty()
                            && !app.fav_loading
                        {
                            if let Some(client) = &active_client {
                                app.fav_loading = true;
                                dispatch_action(
                                    Action::LoadFavFolders,
                                    client.clone(),
                                    &app,
                                    async_tx.clone(),
                                );
                            }
                        }
                    }
                    ClientEvent::DaemonAppeared => {
                        if !app.connected && !reconnecting {
                            reconnecting = true;
                            let tx = async_tx.clone();
                            let sig_tx = signal_tx.clone();
                            tokio::spawn(async move {
                                let res = match DaemonClient::connect_existing().await {
                                    Ok(c) => establish_session(c, multi, sig_tx).await,
                                    Err(err) => Err(err),
                                };
                                let _ = tx.send(AsyncResult::ReconnectDone(res));
                            });
                        }
                    }
                    other => app.apply_signal(other),
                }
            }
            maybe_res = async_rx.recv() => {
                let Some(res) = maybe_res else {
                    continue;
                };
                match res {
                    AsyncResult::SearchDone { req_id, res } => {
                        app.apply_search_results(req_id, res);
                    }
                    AsyncResult::SearchCollectionsDone { req_id, res } => {
                        app.apply_search_collections(req_id, res);
                    }
                    AsyncResult::VideoDetailsDone { res } => {
                        app.apply_video_details(res);
                    }
                    AsyncResult::ToplistDone(res) => {
                        app.apply_toplist(res);
                    }
                    AsyncResult::RegionRcmdDone { page, res } => {
                        app.apply_region_rcmd(page, res);
                    }
                    AsyncResult::FavFoldersDone(res) => {
                        app.apply_fav_folders(res);
                    }
                    AsyncResult::FavItemsDone {
                        folder_id,
                        page,
                        res,
                    } => {
                        app.apply_fav_items(folder_id, page, res);
                    }
                    AsyncResult::PlaylistsLoaded(res) => {
                        app.apply_playlists(res);
                    }
                    AsyncResult::PlaylistTracksLoaded { playlist_id, res } => {
                        app.apply_playlist_tracks(playlist_id, res);
                    }
                    AsyncResult::AllPlaylistTracksLoaded(entries) => {
                        app.apply_all_playlist_tracks(entries);
                    }
                    AsyncResult::SavedCollectionsLoaded(res) => {
                        app.apply_saved_collections(res);
                    }
                    AsyncResult::CollectionSaveToggled {
                        collection_id,
                        title,
                        res,
                    } => {
                        app.apply_collection_save_toggled(collection_id, title, res);
                    }
                    AsyncResult::LikeToggled { track_id, res } => {
                        app.apply_like_toggled(track_id, res);
                    }
                    AsyncResult::HistoryLoaded(res) => {
                        app.apply_history(res);
                    }
                    AsyncResult::ListeningStatsLoaded(res) => {
                        app.apply_listening_stats(res);
                    }
                    AsyncResult::LyricsLoaded(res) => match res {
                        Ok(doc) => app.lyrics = doc,
                        Err(err) => app.set_toast(err, true),
                    },
                    AsyncResult::SmsCodeSent { req_id, res } => {
                        app.apply_sms_code_sent(req_id, res);
                    }
                    AsyncResult::SmsLoginDone { req_id, res } => {
                        app.apply_sms_login_result(req_id, res);
                    }
                    AsyncResult::QrGenerated { req_id, res } => {
                        app.apply_qr_generated(req_id, res);
                    }
                    AsyncResult::QrPolled { req_id, res } => {
                        app.apply_qr_poll(req_id, res);
                    }
                    AsyncResult::Toast { message, is_error } => {
                        app.set_toast(message, is_error);
                    }
                    AsyncResult::ConfigSaved { res } => {
                        if let Err(err) = res {
                            app.set_toast(format!("保存配置失败：{err}"), true);
                        }
                    }
                    AsyncResult::PositionSynced(state) => {
                        app.apply_playback_state(state);
                    }
                    AsyncResult::ReconnectDone(res) => {
                        reconnecting = false;
                        match res {
                            Ok(new_session) => {
                                let client = new_session.client.clone();
                                if let Some(old_task) = signal_task.replace(new_session.signal_task) {
                                    old_task.abort();
                                }
                                active_client = Some(new_session.client);
                                app.connected = true;
                                app.set_toast("已重新连接后台服务", false);
                                sync_initial_state(&client, &mut app).await;
                            }
                            Err(_) => {
                                last_reconnect_attempt = Instant::now();
                            }
                        }
                    }
                }
            }
            _ = ticker.tick() => {
                app.tick();
                if app.playback.status == bilitune_core::models::PlaybackStatus::Playing {
                    let next_pos = app.playback.position_ms.saturating_add(TICK_INTERVAL.as_millis() as u64);
                    app.playback.position_ms = if app.playback.duration_ms > 0 {
                        next_pos.min(app.playback.duration_ms)
                    } else {
                        next_pos
                    };
                    if let Some(client) = &active_client {
                        if last_position_sync.elapsed() >= Duration::from_secs(1) {
                            last_position_sync = Instant::now();
                            let client = client.clone();
                            let tx = async_tx.clone();
                            tokio::spawn(async move {
                                if let Ok(state) = client.get_state().await {
                                    let _ = tx.send(AsyncResult::PositionSynced(state));
                                }
                            });
                        }
                    }
                }
                if let (Some(client), Some((req_id, key))) = (&active_client, app.take_due_qr_poll()) {
                    let client = client.clone();
                    let tx = async_tx.clone();
                    tokio::spawn(async move {
                        let res = client.poll_qr_login(&key).await;
                        let _ = tx.send(AsyncResult::QrPolled { req_id, res });
                    });
                }
                if !app.connected
                    && !reconnecting
                    && last_reconnect_attempt.elapsed() >= RECONNECT_INTERVAL
                {
                    reconnecting = true;
                    last_reconnect_attempt = Instant::now();
                    let tx = async_tx.clone();
                    let sig_tx = signal_tx.clone();
                    tokio::spawn(async move {
                        let res = match DaemonClient::connect_existing().await {
                            Ok(c) => establish_session(c, multi, sig_tx).await,
                            Err(err) => Err(err),
                        };
                        let _ = tx.send(AsyncResult::ReconnectDone(res));
                    });
                }
            }
        }
    };

    let _ = kitty.clear(guard.terminal.backend_mut());
    if let Some(task) = signal_task.take() {
        task.abort();
    }

    match exit_reason {
        ExitReason::Detach => {
            if let Some(client) = active_client {
                client.detach().await;
            }
        }
        ExitReason::QuitDaemon => {
            if let Some(client) = active_client {
                let _ = client.quit().await;
            }
        }
        ExitReason::SessionReplaced => {
            // Daemon already evicted this session; restore terminal and exit 0.
        }
    }

    drop(guard);
    Ok(())
}

fn dispatch_action(
    action: Action,
    client: DaemonClient,
    app: &App,
    tx: mpsc::UnboundedSender<AsyncResult>,
) {
    match action {
        Action::None | Action::Detach | Action::QuitDaemon => {}
        Action::PlayTrack(track) => {
            tokio::spawn(async move {
                if let Err(err) = client.play_track(&track).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::PlayTracks {
            tracks,
            start_index,
        } => {
            let count = tracks.len();
            tokio::spawn(async move {
                if let Err(err) = client.play_tracks(&tracks, start_index).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                } else {
                    let _ = tx.send(AsyncResult::Toast {
                        message: format!("开始播放合集（共 {count} 首）"),
                        is_error: false,
                    });
                }
            });
        }
        Action::PlayPause => {
            tokio::spawn(async move {
                if let Err(err) = client.play_pause().await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::Next => {
            tokio::spawn(async move {
                if let Err(err) = client.next().await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::Previous => {
            tokio::spawn(async move {
                if let Err(err) = client.previous().await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::Seek(pos_ms) => {
            tokio::spawn(async move {
                if let Err(err) = client.seek(pos_ms).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::SetVolume(vol) => {
            tokio::spawn(async move {
                if let Err(err) = client.set_volume(vol).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::SetPlayMode(mode) => {
            tokio::spawn(async move {
                if let Err(err) = client.set_play_mode(mode).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::Enqueue(track) => {
            tokio::spawn(async move {
                match client.enqueue(&track).await {
                    Ok(_) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: format!("已加入队列：{}", track.title),
                            is_error: false,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::EnqueueMany(tracks) => {
            let count = tracks.len();
            tokio::spawn(async move {
                for track in &tracks {
                    if let Err(err) = client.enqueue(track).await {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                        return;
                    }
                }
                let _ = tx.send(AsyncResult::Toast {
                    message: format!("已加入 {count} 个分集"),
                    is_error: false,
                });
            });
        }
        Action::RemoveFromQueue(idx) => {
            tokio::spawn(async move {
                if let Err(err) = client.remove_from_queue(idx).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::MoveQueueItem { from, to } => {
            tokio::spawn(async move {
                if let Err(err) = client.move_queue_item(from, to).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::ClearQueue => {
            tokio::spawn(async move {
                if let Err(err) = client.clear_queue().await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                }
            });
        }
        Action::Search { keyword, page } => {
            let req_id = app.search_request_id;
            tokio::spawn(async move {
                let res = client.search(&keyword, page, SEARCH_PAGE_SIZE).await;
                let _ = tx.send(AsyncResult::SearchDone { req_id, res });
            });
        }
        Action::SearchCollections { keyword, page } => {
            let req_id = app.search_request_id;
            tokio::spawn(async move {
                let res = client.search_collections(&keyword, page).await;
                let _ = tx.send(AsyncResult::SearchCollectionsDone { req_id, res });
            });
        }
        Action::LoadVideoDetails(bvid) => {
            tokio::spawn(async move {
                let res = client
                    .get_video_details(&bvid)
                    .await
                    .map(|d| (d.track, d.pages));
                let _ = tx.send(AsyncResult::VideoDetailsDone { res });
            });
        }
        Action::LoadToplist => {
            tokio::spawn(async move {
                let res = client.get_toplist().await;
                let _ = tx.send(AsyncResult::ToplistDone(res));
            });
        }
        Action::LoadRegionRcmd { page } => {
            tokio::spawn(async move {
                let res = client.get_region_rcmd(page, REGION_RCMD_COUNT).await;
                let _ = tx.send(AsyncResult::RegionRcmdDone { page, res });
            });
        }
        Action::StartRoam(seed_bvid) => {
            tokio::spawn(async move {
                match client.start_roam(&seed_bvid).await {
                    Ok(added) => {
                        let msg = if added.is_empty() {
                            "未找到新的漫游推荐曲目".to_string()
                        } else {
                            format!("已开启无限漫游，新增 {} 首曲目", added.len())
                        };
                        let _ = tx.send(AsyncResult::Toast {
                            message: msg,
                            is_error: false,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::LoadFavFolders => {
            tokio::spawn(async move {
                let res = client.get_fav_folders().await;
                let _ = tx.send(AsyncResult::FavFoldersDone(res));
            });
        }
        Action::LoadFavItems { folder, page } => {
            let folder_id = folder.id;
            tokio::spawn(async move {
                let res = client.get_fav_items(&folder, page, FAV_PAGE_SIZE).await;
                let _ = tx.send(AsyncResult::FavItemsDone {
                    folder_id,
                    page,
                    res,
                });
            });
        }
        Action::ImportFavFolder(folder) => {
            tokio::spawn(async move {
                let mut collected = Vec::new();
                let mut truncated = false;
                for page in 1..=FAV_IMPORT_MAX_PAGES {
                    match client.get_fav_items(&folder, page, FAV_PAGE_SIZE).await {
                        Ok(data) => {
                            let has_more = data.has_more;
                            collected.extend(data.items);
                            if !has_more {
                                break;
                            }
                            if page == FAV_IMPORT_MAX_PAGES {
                                truncated = true;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(AsyncResult::Toast {
                                message: err,
                                is_error: true,
                            });
                            return;
                        }
                    }
                }
                if collected.is_empty() {
                    let _ = tx.send(AsyncResult::Toast {
                        message: format!("收藏夹「{}」为空，无法转存", folder.title),
                        is_error: false,
                    });
                    return;
                }
                import_tracks_to_new_playlist(client, folder.title, collected, truncated, tx)
                    .await;
            });
        }
        Action::LoadPlaylists => {
            tokio::spawn(async move {
                let res = client.list_playlists().await;
                let _ = tx.send(AsyncResult::PlaylistsLoaded(res));
            });
        }
        Action::LoadPlaylistTracks(playlist_id) => {
            tokio::spawn(async move {
                let res = client.get_playlist_tracks(playlist_id).await;
                let _ = tx.send(AsyncResult::PlaylistTracksLoaded { playlist_id, res });
            });
        }
        Action::CreatePlaylist(name) => {
            tokio::spawn(async move {
                match client.create_playlist(&name).await {
                    Ok(pl) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: format!("已新建歌单「{}」", pl.name),
                            is_error: false,
                        });
                        let lists = client.list_playlists().await;
                        let _ = tx.send(AsyncResult::PlaylistsLoaded(lists));
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::DeletePlaylist(playlist_id) => {
            tokio::spawn(async move {
                match client.delete_playlist(playlist_id).await {
                    Ok(()) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: "已删除歌单".into(),
                            is_error: false,
                        });
                        let lists = client.list_playlists().await;
                        let _ = tx.send(AsyncResult::PlaylistsLoaded(lists));
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::RenamePlaylist { playlist_id, name } => {
            tokio::spawn(async move {
                match client.rename_playlist(playlist_id, &name).await {
                    Ok(pl) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: format!("歌单已重命名为「{}」", pl.name),
                            is_error: false,
                        });
                        let lists = client.list_playlists().await;
                        let _ = tx.send(AsyncResult::PlaylistsLoaded(lists));
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::MoveTrackToPlaylist {
            from_playlist_id,
            to_playlist_id,
            to_playlist_name,
            track,
        } => {
            tokio::spawn(async move {
                match client
                    .move_track_between_playlists(from_playlist_id, to_playlist_id, &track)
                    .await
                {
                    Ok(true) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: format!("已移动到歌单「{to_playlist_name}」"),
                            is_error: false,
                        });
                    }
                    Ok(false) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: format!(
                                "目标歌单「{to_playlist_name}」已存在该曲，已从原歌单移除重复项"
                            ),
                            is_error: false,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::LoadSavedCollections => {
            tokio::spawn(async move {
                let res = client.list_saved_collections().await;
                let _ = tx.send(AsyncResult::SavedCollectionsLoaded(res));
            });
        }
        Action::LoadLocalSearchIndex => {
            tokio::spawn(async move {
                let lists_res = client.list_playlists().await;
                if let Ok(lists) = &lists_res {
                    let mut custom_entries = Vec::new();
                    for pl in lists.iter().filter(|p| !p.is_builtin_liked) {
                        if let Ok(tracks) = client.get_playlist_tracks(pl.id).await {
                            custom_entries.push((pl.id, pl.name.clone(), tracks));
                        }
                    }
                    let _ = tx.send(AsyncResult::AllPlaylistTracksLoaded(custom_entries));
                }
                let _ = tx.send(AsyncResult::PlaylistsLoaded(lists_res));
                let liked_res = client.get_playlist_tracks(LIKED_PLAYLIST_ID).await;
                let _ = tx.send(AsyncResult::PlaylistTracksLoaded {
                    playlist_id: LIKED_PLAYLIST_ID,
                    res: liked_res,
                });
                let cols_res = client.list_saved_collections().await;
                let _ = tx.send(AsyncResult::SavedCollectionsLoaded(cols_res));
                let hist_res = client.get_history(200).await;
                let _ = tx.send(AsyncResult::HistoryLoaded(hist_res));
            });
        }
        Action::ToggleSaveCollection(collection) => {
            let collection_id = collection.id.clone();
            let title = collection.title.clone();
            tokio::spawn(async move {
                let res = client.toggle_saved_collection(&collection).await;
                let _ = tx.send(AsyncResult::CollectionSaveToggled {
                    collection_id,
                    title,
                    res,
                });
            });
        }
        Action::RemoveSavedCollection(collection_id) => {
            tokio::spawn(async move {
                match client.remove_saved_collection(&collection_id).await {
                    Ok(true) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: "已取消收藏该合集".into(),
                            is_error: false,
                        });
                        let cols = client.list_saved_collections().await;
                        let _ = tx.send(AsyncResult::SavedCollectionsLoaded(cols));
                    }
                    Ok(false) => {}
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::AddToPlaylist {
            playlist_id,
            playlist_name,
            track,
        } => {
            tokio::spawn(async move {
                match client.add_to_playlist(playlist_id, &track).await {
                    Ok(true) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: format!("已加入歌单「{playlist_name}」"),
                            is_error: false,
                        });
                    }
                    Ok(false) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: format!("歌曲已在歌单「{playlist_name}」中"),
                            is_error: false,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::RemoveFromPlaylist {
            playlist_id,
            bvid,
            cid,
        } => {
            tokio::spawn(async move {
                match client.remove_from_playlist(playlist_id, &bvid, &cid).await {
                    Ok(true) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: "已从歌单移除".into(),
                            is_error: false,
                        });
                    }
                    Ok(false) => {}
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::ToggleLike(track) => {
            let track_id = track.id.clone();
            tokio::spawn(async move {
                let res = client.toggle_like(&track).await;
                let _ = tx.send(AsyncResult::LikeToggled { track_id, res });
            });
        }
        Action::LoadHistory => {
            tokio::spawn(async move {
                let res = client.get_history(HISTORY_LIMIT).await;
                let _ = tx.send(AsyncResult::HistoryLoaded(res));
            });
        }
        Action::LoadListeningStats => {
            tokio::spawn(async move {
                let res = client.get_listening_stats().await;
                let _ = tx.send(AsyncResult::ListeningStatsLoaded(res));
            });
        }
        Action::SetLyricOffset(offset_ms) => {
            tokio::spawn(async move {
                if let Err(err) = client.set_lyric_offset(offset_ms).await {
                    let _ = tx.send(AsyncResult::Toast {
                        message: err,
                        is_error: true,
                    });
                    let lyrics_res = client.get_lyrics().await;
                    let _ = tx.send(AsyncResult::LyricsLoaded(lyrics_res));
                }
            });
        }
        Action::StartQrLogin => {
            let req_id = app.qr_request_id;
            tokio::spawn(async move {
                let res = client.start_qr_login().await;
                let _ = tx.send(AsyncResult::QrGenerated { req_id, res });
            });
        }
        Action::StartSmsLogin { country_cid, phone } => {
            let req_id = app.sms_request_id;
            tokio::spawn(async move {
                let res = client.start_sms_login(&country_cid, &phone).await;
                let _ = tx.send(AsyncResult::SmsCodeSent { req_id, res });
            });
        }
        Action::SubmitSmsCode {
            country_cid,
            phone,
            code,
            captcha_key,
        } => {
            let req_id = app.sms_request_id;
            tokio::spawn(async move {
                let res = client
                    .submit_sms_code(&country_cid, &phone, &code, &captcha_key)
                    .await;
                let _ = tx.send(AsyncResult::SmsLoginDone { req_id, res });
            });
        }
        Action::Logout => {
            tokio::spawn(async move {
                match client.logout().await {
                    Ok(()) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: "已退出登录".into(),
                            is_error: false,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AsyncResult::Toast {
                            message: err,
                            is_error: true,
                        });
                    }
                }
            });
        }
        Action::UpdateConfig(cfg) => {
            tokio::spawn(async move {
                let res = client.update_config(&cfg).await;
                let _ = tx.send(AsyncResult::ConfigSaved { res });
            });
        }
    }
}

fn format_fav_import_toast(name: &str, added: usize, fetched: usize, truncated: bool) -> String {
    if truncated {
        format!(
            "已将「{name}」转存为本地歌单（共 {added} 首）（已达上限，仅转存前 {fetched} 首）"
        )
    } else {
        format!("已将「{name}」转存为本地歌单（共 {added} 首）")
    }
}

async fn import_tracks_to_new_playlist(
    client: DaemonClient,
    name: String,
    tracks: Vec<Track>,
    truncated: bool,
    tx: mpsc::UnboundedSender<AsyncResult>,
) {
    let pl = match client.create_playlist(&name).await {
        Ok(pl) => pl,
        Err(err) => {
            let _ = tx.send(AsyncResult::Toast {
                message: err,
                is_error: true,
            });
            return;
        }
    };
    let mut added = 0usize;
    for track in &tracks {
        match client.add_to_playlist(pl.id, track).await {
            Ok(true) => added += 1,
            Ok(false) => {}
            Err(err) => {
                let _ = tx.send(AsyncResult::Toast {
                    message: err,
                    is_error: true,
                });
                return;
            }
        }
    }
    let _ = tx.send(AsyncResult::Toast {
        message: format_fav_import_toast(&pl.name, added, tracks.len(), truncated),
        is_error: false,
    });
    let lists = client.list_playlists().await;
    let _ = tx.send(AsyncResult::PlaylistsLoaded(lists));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_default_multi_and_all_subcommands() {
        let def = Cli::try_parse_from(["bilitune"]).unwrap();
        assert!(!def.multi);
        assert!(def.command.is_none());

        let multi = Cli::try_parse_from(["bilitune", "--multi"]).unwrap();
        assert!(multi.multi);
        assert!(multi.command.is_none());

        assert!(matches!(
            Cli::try_parse_from(["bilitune", "toggle"]).unwrap().command,
            Some(Command::Toggle)
        ));
        assert!(matches!(
            Cli::try_parse_from(["bilitune", "next"]).unwrap().command,
            Some(Command::Next)
        ));
        assert!(matches!(
            Cli::try_parse_from(["bilitune", "prev"]).unwrap().command,
            Some(Command::Prev)
        ));
        assert!(matches!(
            Cli::try_parse_from(["bilitune", "status"]).unwrap().command,
            Some(Command::Status)
        ));
        assert!(matches!(
            Cli::try_parse_from(["bilitune", "quit"]).unwrap().command,
            Some(Command::Quit)
        ));
    }

    #[test]
    fn fav_import_toast_includes_truncation_notice_when_capped() {
        assert_eq!(
            format_fav_import_toast("收藏夹A", 12, 12, false),
            "已将「收藏夹A」转存为本地歌单（共 12 首）"
        );
        assert_eq!(
            format_fav_import_toast("收藏夹A", 200, 200, true),
            "已将「收藏夹A」转存为本地歌单（共 200 首）（已达上限，仅转存前 200 首）"
        );
    }

    #[test]
    fn window_title_reflects_playing_paused_and_idle_states() {
        use bilitune_core::models::{Artist, PlaybackState, PlaybackStatus};

        let mut state = PlaybackState::default();
        assert_eq!(format_window_title(&state), "BiliTune");

        state.current_track = Some(Track {
            id: TrackId::new("BV1title", "1"),
            title: "夜曲".into(),
            artist: Artist {
                id: Some("1".into()),
                name: "周杰伦".into(),
            },
            duration_secs: 220,
            cover_url: String::new(),
            page_count: 1,
            part_title: None,
        });
        state.status = PlaybackStatus::Idle;
        assert_eq!(format_window_title(&state), "BiliTune");

        state.status = PlaybackStatus::Playing;
        assert_eq!(format_window_title(&state), "♪ 夜曲 — 周杰伦 · BiliTune");

        state.status = PlaybackStatus::Paused;
        assert_eq!(format_window_title(&state), "❚❚ 夜曲 — 周杰伦 · BiliTune");
    }
}

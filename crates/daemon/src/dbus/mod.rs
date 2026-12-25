pub mod control;
pub mod mpris;

use std::sync::Arc;

use bilimusic_core::models::VisualizerFrame;
use futures_lite::StreamExt;
use tokio::sync::{Mutex, broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use zbus::fdo::DBusProxy;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, connection};

use crate::dbus::control::{Control1, to_json};
use crate::dbus::mpris::{
    MprisPlayer, MprisRoot, MprisSnapshot, emit_player_properties_changed,
};
use crate::player::{AuthService, DaemonEvent, PlayerService, SmsAuthProvider, StreamResolver};

pub const CONTROL_BUS_NAME: &str = "io.github.bilimusic.Player";
pub const CONTROL_OBJECT_PATH: &str = "/io/github/bilimusic/Player";
pub const CONTROL_INTERFACE: &str = "io.github.bilimusic.Control1";

pub const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.bilimusic";
pub const MPRIS_OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
pub const MPRIS_ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
pub const MPRIS_PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";

pub const PROTOCOL_VERSION: u32 = 2;

pub fn should_cleanup_owner<'a>(
    old_owner: Option<&'a str>,
    new_owner: Option<&str>,
) -> Option<&'a str> {
    let old = old_owner.filter(|s| !s.is_empty())?;
    let vanished = new_owner.is_none_or(str::is_empty);
    vanished.then_some(old)
}

pub struct DbusService {
    pub connection: Connection,
    pub tasks: Vec<JoinHandle<()>>,
}

impl DbusService {
    pub async fn shutdown(self) {
        for task in self.tasks {
            task.abort();
        }
        drop(self.connection);
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn start_dbus_service(
    player: Arc<Mutex<PlayerService>>,
    resolver: Arc<dyn StreamResolver>,
    auth: Arc<dyn AuthService>,
    sms_auth: Arc<dyn SmsAuthProvider>,
    shutdown_tx: watch::Sender<bool>,
    seeked_tx: mpsc::UnboundedSender<i64>,
    seeked_rx: mpsc::UnboundedReceiver<i64>,
    event_rx: broadcast::Receiver<DaemonEvent>,
    vis_rx: watch::Receiver<VisualizerFrame>,
    initial_mpris: MprisSnapshot,
) -> zbus::Result<DbusService> {
    let control = Control1::new(
        Arc::clone(&player),
        resolver,
        auth,
        sms_auth,
        shutdown_tx.clone(),
        seeked_tx,
    );
    let mpris_root = MprisRoot::new(Arc::clone(&player), shutdown_tx);
    let mpris_player = MprisPlayer::new(Arc::clone(&player));

    let connection = connection::Builder::session()?
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .name(CONTROL_BUS_NAME)?
        .name(MPRIS_BUS_NAME)?
        .serve_at(CONTROL_OBJECT_PATH, control)?
        .serve_at(MPRIS_OBJECT_PATH, mpris_root)?
        .serve_at(MPRIS_OBJECT_PATH, mpris_player)?
        .build()
        .await?;

    let control_emitter = SignalEmitter::new(&connection, CONTROL_OBJECT_PATH)?.into_owned();
    let mpris_emitter = SignalEmitter::new(&connection, MPRIS_OBJECT_PATH)?.into_owned();

    let dbus_proxy = DBusProxy::new(&connection).await?;
    let mut name_owner_stream = dbus_proxy.receive_name_owner_changed().await?;

    let vis_task = tokio::spawn(run_visualizer_pump(vis_rx, control_emitter.clone()));

    let owner_player = Arc::clone(&player);
    let owner_task = tokio::spawn(async move {
        while let Some(signal) = name_owner_stream.next().await {
            let Ok(args) = signal.args() else {
                continue;
            };
            let old_owner = args.old_owner().as_ref().map(|n| n.as_str());
            let new_owner = args.new_owner().as_ref().map(|n| n.as_str());
            if let Some(vanished) = should_cleanup_owner(old_owner, new_owner) {
                owner_player.lock().await.unregister_client(vanished);
            }
        }
        tracing::warn!("NameOwnerChanged stream ended");
    });

    let event_task = tokio::spawn(run_event_pump(
        event_rx,
        seeked_rx,
        player,
        control_emitter,
        mpris_emitter,
        initial_mpris,
    ));

    Ok(DbusService {
        connection,
        tasks: vec![vis_task, owner_task, event_task],
    })
}

async fn run_visualizer_pump(
    mut vis_rx: watch::Receiver<VisualizerFrame>,
    emitter: SignalEmitter<'static>,
) {
    while vis_rx.changed().await.is_ok() {
        let frame = vis_rx.borrow_and_update().clone();
        match serde_json::to_string(&frame) {
            Ok(json) => {
                if let Err(err) = Control1::visualizer_frame(&emitter, &json).await {
                    tracing::debug!(error = %err, "failed to emit VisualizerFrame signal");
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to serialize VisualizerFrame");
            }
        }
    }
}

async fn run_event_pump(
    mut event_rx: broadcast::Receiver<DaemonEvent>,
    mut seeked_rx: mpsc::UnboundedReceiver<i64>,
    player: Arc<Mutex<PlayerService>>,
    control_emitter: SignalEmitter<'static>,
    mpris_emitter: SignalEmitter<'static>,
    mut mpris_state: MprisSnapshot,
) {
    loop {
        tokio::select! {
            recv = event_rx.recv() => {
                match recv {
                    Ok(event) => {
                        handle_daemon_event(
                            event,
                            &control_emitter,
                            &mpris_emitter,
                            &mut mpris_state,
                        )
                        .await;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "daemon event receiver lagged; resyncing snapshots");
                        resync_snapshots(
                            &player,
                            &control_emitter,
                            &mpris_emitter,
                            &mut mpris_state,
                        )
                        .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            seeked = seeked_rx.recv() => {
                if let Some(pos_us) = seeked {
                    if let Err(err) = MprisPlayer::seeked(&mpris_emitter, pos_us).await {
                        tracing::debug!(error = %err, "failed to emit MPRIS Seeked signal");
                    }
                } else {
                    break;
                }
            }
        }
    }
}

async fn handle_daemon_event(
    event: DaemonEvent,
    control_emitter: &SignalEmitter<'static>,
    mpris_emitter: &SignalEmitter<'static>,
    mpris_state: &mut MprisSnapshot,
) {
    match event {
        DaemonEvent::StateChanged(state) => {
            if let Ok(json) = to_json(&state) {
                let _ = Control1::state_changed(control_emitter, &json).await;
            }
            let prev = mpris_state.clone();
            mpris_state.apply_state(&state);
            let changed = mpris_state.diff_changed_properties(&prev);
            let _ = emit_player_properties_changed(mpris_emitter, changed).await;
        }
        DaemonEvent::MetadataChanged { track, cover_path } => {
            if let Ok(track_json) = to_json(&track) {
                let cover_str = cover_path
                    .as_ref()
                    .and_then(|p| p.to_str())
                    .unwrap_or_default();
                let _ = Control1::metadata_changed(control_emitter, &track_json, cover_str).await;
            }
            let prev = mpris_state.clone();
            mpris_state.apply_metadata(track, cover_path);
            let changed = mpris_state.diff_changed_properties(&prev);
            let _ = emit_player_properties_changed(mpris_emitter, changed).await;
        }
        DaemonEvent::QueueChanged {
            items,
            current_index,
        } => {
            if let Ok(items_json) = to_json(&items) {
                let idx_i64 = current_index
                    .and_then(|i| i64::try_from(i).ok())
                    .unwrap_or(-1);
                let _ = Control1::queue_changed(control_emitter, &items_json, idx_i64).await;
            }
            let prev = mpris_state.clone();
            mpris_state.apply_queue_len(items.len());
            let changed = mpris_state.diff_changed_properties(&prev);
            let _ = emit_player_properties_changed(mpris_emitter, changed).await;
        }
        DaemonEvent::PlaylistChanged => {
            let _ = Control1::playlist_changed(control_emitter).await;
        }
        DaemonEvent::LyricsChanged(lyrics) => {
            if let Ok(json) = to_json(&lyrics) {
                let _ = Control1::lyrics_changed(control_emitter, &json).await;
            }
        }
        DaemonEvent::LoginStateChanged(status) => {
            if let Ok(json) = to_json(&status) {
                let _ = Control1::login_state_changed(control_emitter, &json).await;
            }
        }
        DaemonEvent::SessionReplaced { target_bus_name } => {
            let _ = Control1::session_replaced(control_emitter, &target_bus_name).await;
        }
        DaemonEvent::ErrorOccurred { category, message } => {
            let _ = Control1::error_occurred(control_emitter, &category, &message).await;
        }
    }
}

async fn resync_snapshots(
    player: &Arc<Mutex<PlayerService>>,
    control_emitter: &SignalEmitter<'static>,
    mpris_emitter: &SignalEmitter<'static>,
    mpris_state: &mut MprisSnapshot,
) {
    let (state, queue, current_index, cover_path, lyrics) = {
        let p = player.lock().await;
        (
            p.state(),
            p.queue(),
            p.current_index(),
            p.current_cover_path(),
            p.current_lyrics(),
        )
    };
    if let Ok(state_json) = to_json(&state) {
        let _ = Control1::state_changed(control_emitter, &state_json).await;
    }
    if let Ok(track_json) = to_json(&state.current_track) {
        let cover_str = cover_path
            .as_ref()
            .and_then(|p| p.to_str())
            .unwrap_or_default();
        let _ = Control1::metadata_changed(control_emitter, &track_json, cover_str).await;
    }
    if let Ok(items_json) = to_json(&queue) {
        let idx_i64 = current_index
            .and_then(|i| i64::try_from(i).ok())
            .unwrap_or(-1);
        let _ = Control1::queue_changed(control_emitter, &items_json, idx_i64).await;
    }
    if let Ok(lyrics_json) = to_json(&lyrics) {
        let _ = Control1::lyrics_changed(control_emitter, &lyrics_json).await;
    }
    let _ = Control1::playlist_changed(control_emitter).await;
    let prev = mpris_state.clone();
    *mpris_state = MprisSnapshot::from_parts(&state, queue.len(), cover_path);
    let changed = mpris_state.diff_changed_properties(&prev);
    let _ = emit_player_properties_changed(mpris_emitter, changed).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_owner_changed_triggers_cleanup_only_when_owner_vanishes() {
        assert_eq!(should_cleanup_owner(Some(":1.42"), None), Some(":1.42"));
        assert_eq!(should_cleanup_owner(Some(":1.42"), Some("")), Some(":1.42"));
        assert_eq!(should_cleanup_owner(Some(":1.42"), Some(":1.99")), None);
        assert_eq!(should_cleanup_owner(None, Some(":1.42")), None);
        assert_eq!(should_cleanup_owner(Some(""), None), None);
    }

    #[test]
    fn protocol_version_is_two() {
        assert_eq!(PROTOCOL_VERSION, 2);
    }
}

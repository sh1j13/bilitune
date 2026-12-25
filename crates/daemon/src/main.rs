use std::sync::Arc;
use std::time::Duration;

use bilimusic_core::auth::keyring::{CredentialStore, Oo7KeyringStore};
use bilimusic_core::auth::qr::QrAuthService;
use bilimusic_core::auth::refresh::{CookieRefreshService, RefreshOutcome};
use bilimusic_core::auth::sms::SmsAuthService;
use bilimusic_core::bili::api::BiliApi;
use bilimusic_core::bili::client::BiliClient;
use bilimusic_core::cache::CoverCache;
use bilimusic_core::config::{AppConfig, XdgPaths};
use bilimusic_core::lyrics::LyricsService;
use bilimusic_daemon::audio::AudioEngine;
use bilimusic_daemon::audio::gst_engine::GStreamerEngine;
use bilimusic_daemon::dbus::mpris::MprisSnapshot;
use bilimusic_daemon::dbus::{CONTROL_BUS_NAME, MPRIS_BUS_NAME, start_dbus_service};
use bilimusic_daemon::player::{AuthService, PlayerService, SmsAuthProvider, StreamResolver};
use tokio::sync::{Mutex, mpsc, watch};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let paths = XdgPaths::resolve()?;
    let config = AppConfig::load_or_default(&paths)?;
    let cover_max_bytes = config.cover_cache_max_mb.saturating_mul(1024 * 1024);

    let client = Arc::new(BiliClient::new()?);
    let api = Arc::new(BiliApi::new(Arc::clone(&client)));
    let covers = Arc::new(CoverCache::with_max_bytes(
        paths.covers_dir(),
        cover_max_bytes,
    )?);
    let keyring: Arc<dyn CredentialStore> = Arc::new(Oo7KeyringStore::new());
    let auth = Arc::new(QrAuthService::new(
        Arc::clone(&client),
        Arc::clone(&keyring),
    ));
    let (shared_epoch, shared_lock) = auth.shared_sync();
    let cookie_refresher = Arc::new(CookieRefreshService::new(
        Arc::clone(&client),
        Arc::clone(&keyring),
        Arc::clone(&shared_epoch),
        Arc::clone(&shared_lock),
    ));
    let sms_auth = Arc::new(SmsAuthService::with_shared_sync(
        Arc::clone(&client),
        keyring,
        shared_epoch,
        shared_lock,
    ));
    let lyrics = Arc::new(LyricsService::new(Arc::clone(&client), paths.lyrics_dir())?);

    let (engine, mut audio_rx) = GStreamerEngine::new()?;
    let engine: Arc<dyn AudioEngine> = Arc::new(engine);

    let player = PlayerService::new(
        Arc::clone(&api),
        covers,
        Arc::clone(&auth),
        Arc::clone(&sms_auth),
        lyrics,
        engine,
        paths,
        config,
    )?;
    let event_rx = player.subscribe_events();
    let vis_rx = player.visualizer_rx();
    let initial_mpris = MprisSnapshot::from_parts(
        &player.state(),
        player.queue_len(),
        player.current_cover_path(),
    );

    let player = Arc::new(Mutex::new(player));
    let resolver: Arc<dyn StreamResolver> = api;
    let auth_service: Arc<dyn AuthService> = auth;
    let sms_auth_service: Arc<dyn SmsAuthProvider> = sms_auth;

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let (seeked_tx, seeked_rx) = mpsc::unbounded_channel();

    let dbus = start_dbus_service(
        Arc::clone(&player),
        resolver,
        Arc::clone(&auth_service),
        sms_auth_service,
        shutdown_tx.clone(),
        seeked_tx,
        seeked_rx,
        event_rx,
        vis_rx,
        initial_mpris,
    )
    .await?;

    tracing::info!(
        control = CONTROL_BUS_NAME,
        mpris = MPRIS_BUS_NAME,
        "bilimusicd ready on session bus"
    );

    let audio_player = Arc::clone(&player);
    let audio_task = tokio::spawn(async move {
        while let Some(event) = audio_rx.recv().await {
            audio_player.lock().await.handle_audio_event(event).await;
        }
    });

    let bootstrap_client = Arc::clone(&client);
    let restore_player = Arc::clone(&player);
    let restore_auth = Arc::clone(&auth_service);
    let startup_refresher = Arc::clone(&cookie_refresher);
    let initial_player_epoch = player.lock().await.auth_epoch();
    let initial_auth_epoch = auth_service.auth_epoch();
    let restore_task = tokio::spawn(async move {
        if let Err(err) = bootstrap_client.bootstrap_device().await {
            tracing::warn!(
                error = %err,
                "failed to bootstrap Bilibili device identity on startup; continuing lazily"
            );
        }
        if restore_player.lock().await.auth_epoch() != initial_player_epoch {
            return;
        }
        match restore_auth
            .restore_session_for_epoch(initial_auth_epoch)
            .await
        {
            Ok(Some(status)) => {
                let logged_in = status.logged_in;
                let applied = restore_player
                    .lock()
                    .await
                    .set_auth_status_if_epoch(initial_player_epoch, status);
                if !applied {
                    tracing::debug!(
                        initial_player_epoch,
                        "discarded stale startup restore_session result"
                    );
                } else if logged_in {
                    match startup_refresher.check_and_refresh_if_needed().await {
                        Ok(outcome) => {
                            tracing::info!(
                                ?outcome,
                                "startup Bilibili cookie refresh check finished"
                            );
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "startup Bilibili cookie refresh check failed"
                            );
                        }
                    }
                }
            }
            Ok(None) => {
                tracing::debug!(
                    initial_auth_epoch,
                    "discarded stale startup restore_session result"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to restore saved Bilibili session on startup");
            }
        }
    });
    player
        .lock()
        .await
        .set_restore_abort(restore_task.abort_handle());

    const COOKIE_REFRESH_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
    let periodic_refresher = Arc::clone(&cookie_refresher);
    let refresh_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(COOKIE_REFRESH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;
        loop {
            interval.tick().await;
            match periodic_refresher.check_and_refresh_if_needed().await {
                Ok(RefreshOutcome::NotLoggedIn | RefreshOutcome::UpToDate) => {}
                Ok(outcome) => {
                    tracing::info!(?outcome, "periodic Bilibili cookie refresh finished");
                }
                Err(err) => {
                    tracing::warn!(error = %err, "periodic Bilibili cookie refresh failed");
                }
            }
        }
    });

    wait_for_shutdown(&mut shutdown_rx).await;
    tracing::info!("bilimusicd shutting down");

    refresh_task.abort();
    restore_task.abort();
    audio_task.abort();
    let _ = player.lock().await.shutdown();
    dbus.shutdown().await;

    Ok(())
}

async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = async {
                loop {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            } => {}
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }

    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = async {
                loop {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            } => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
}

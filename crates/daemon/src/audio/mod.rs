pub mod gst_engine;
pub mod spectrum;

use bilimusic_core::bili::client::BiliHeaders;
use bilimusic_core::error::Result;
use bilimusic_core::models::{PlaybackStatus, VisualizerFrame};
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioEvent {
    EndOfStream,
    Error(String),
    Buffering(u8),
    DurationChanged(u64),
    StateChanged(PlaybackStatus),
}

pub trait AudioEngine: Send + Sync {
    fn load_and_play(&self, url: &str, headers: &BiliHeaders) -> Result<()>;
    fn play(&self) -> Result<()>;
    fn pause(&self) -> Result<()>;
    fn stop(&self) -> Result<()>;
    fn seek(&self, position_ms: u64) -> Result<()>;
    fn set_volume(&self, volume: f64) -> Result<()>;
    fn position_ms(&self) -> u64;
    fn duration_ms(&self) -> Option<u64>;
    fn set_visualizer_active(&self, active: bool);
    fn visualizer_rx(&self) -> watch::Receiver<VisualizerFrame>;
}

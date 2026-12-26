use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;

use bilitune_core::bili::client::BiliHeaders;
use bilitune_core::error::{BiliError, Result};
use bilitune_core::models::{PlaybackStatus, VisualizerFrame};
use gstreamer as gst;
use gstreamer::prelude::*;
use tokio::sync::{mpsc, watch};

use crate::audio::spectrum::{
    DEFAULT_FLOOR_DB, DEFAULT_NUM_BARS, DEFAULT_WAVEFORM_LEN, SPECTRUM_BANDS, SpectrumProcessor,
    downsample_waveform, f32le_bytes_to_mono,
};
use crate::audio::{AudioEngine, AudioEvent};

const MIN_VOLUME: f64 = 0.0;
const MAX_VOLUME: f64 = 1.5;
const SPECTRUM_INTERVAL_NS: u64 = 33_333_333;
const BUS_POLL_TIMEOUT: gst::ClockTime = gst::ClockTime::from_mseconds(50);
const UNKNOWN_DURATION: u64 = u64::MAX;

pub fn clamp_volume(volume: f64) -> f64 {
    if volume.is_finite() {
        volume.clamp(MIN_VOLUME, MAX_VOLUME)
    } else if volume.is_infinite() && volume.is_sign_positive() {
        MAX_VOLUME
    } else {
        MIN_VOLUME
    }
}

pub fn configure_http_source(src: &gst::Element, headers: &BiliHeaders) {
    if src.find_property("user-agent").is_some() && !headers.user_agent.is_empty() {
        src.set_property("user-agent", &headers.user_agent);
    }

    if src.find_property("extra-headers").is_some() {
        let mut builder = gst::Structure::builder("headers");
        if !headers.referer.is_empty() {
            builder = builder.field("Referer", &headers.referer);
            let origin = headers.referer.trim_end_matches('/');
            if !origin.is_empty() {
                builder = builder.field("Origin", origin);
            }
        }
        if !headers.accept_language.is_empty() {
            builder = builder.field("Accept-Language", &headers.accept_language);
        }
        if let Some(cookie) = headers.cookie.as_deref() {
            if !cookie.is_empty() {
                builder = builder.field("Cookie", cookie);
            }
        }
        src.set_property("extra-headers", builder.build());
    }
}

fn empty_headers() -> BiliHeaders {
    BiliHeaders {
        user_agent: String::new(),
        referer: String::new(),
        accept_language: String::new(),
        cookie: None,
    }
}

fn make_element(factory: &str, name: &str) -> Result<gst::Element> {
    gst::ElementFactory::make(factory)
        .name(name)
        .build()
        .map_err(|e| BiliError::Playback(format!("failed to create GStreamer element '{factory}': {e}")))
}

pub(crate) fn build_audio_filter_bin(
    visualizer_active: Arc<AtomicBool>,
    latest_waveform: Arc<Mutex<Vec<i8>>>,
) -> Result<(gst::Bin, gst::Element)> {
    let bin = gst::Bin::with_name("bilitune-audio-filter");
    let convert = make_element("audioconvert", "bilitune-audioconvert")?;
    let capsfilter = make_element("capsfilter", "bilitune-capsfilter")?;
    let spectrum = make_element("spectrum", "bilitune-spectrum")?;
    let identity = make_element("identity", "bilitune-waveform-tap")?;

    let caps = gst::Caps::builder("audio/x-raw")
        .field("format", "F32LE")
        .field("layout", "interleaved")
        .build();
    capsfilter.set_property("caps", &caps);

    spectrum.set_property("bands", SPECTRUM_BANDS as u32);
    spectrum.set_property("threshold", DEFAULT_FLOOR_DB as i32);
    spectrum.set_property("interval", SPECTRUM_INTERVAL_NS);
    spectrum.set_property("post-messages", false);

    bin.add_many([&convert, &capsfilter, &spectrum, &identity])
        .map_err(|e| BiliError::Playback(format!("failed to add audio filter elements: {e}")))?;
    gst::Element::link_many([&convert, &capsfilter, &spectrum, &identity])
        .map_err(|e| BiliError::Playback(format!("failed to link audio filter chain: {e}")))?;

    let sink_pad = convert
        .static_pad("sink")
        .ok_or_else(|| BiliError::Playback("audioconvert missing sink pad".into()))?;
    let src_pad = identity
        .static_pad("src")
        .ok_or_else(|| BiliError::Playback("identity missing src pad".into()))?;

    let ghost_sink = gst::GhostPad::with_target(&sink_pad)
        .map_err(|e| BiliError::Playback(format!("failed to create ghost sink pad: {e}")))?;
    let ghost_src = gst::GhostPad::with_target(&src_pad)
        .map_err(|e| BiliError::Playback(format!("failed to create ghost src pad: {e}")))?;

    bin.add_pad(&ghost_sink)
        .map_err(|e| BiliError::Playback(format!("failed to add ghost sink pad: {e}")))?;
    bin.add_pad(&ghost_src)
        .map_err(|e| BiliError::Playback(format!("failed to add ghost src pad: {e}")))?;

    let channels = Arc::new(AtomicUsize::new(1));
    if let Some(tap_sink) = identity.static_pad("sink") {
        let channels_for_caps = Arc::clone(&channels);
        tap_sink.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            if let Some(gst::EventView::Caps(caps_ev)) = info.event().map(|e| e.view()) {
                if let Some(ch) = caps_ev
                    .caps()
                    .structure(0)
                    .and_then(|s| s.get::<i32>("channels").ok())
                {
                    channels_for_caps.store(ch.max(1) as usize, Ordering::Release);
                }
            }
            gst::PadProbeReturn::Ok
        });

        let active_for_buf = visualizer_active;
        let waveform_for_buf = latest_waveform;
        tap_sink.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if !active_for_buf.load(Ordering::Relaxed) {
                return gst::PadProbeReturn::Ok;
            }
            if let Some(buffer) = info.buffer() {
                if let Ok(map) = buffer.map_readable() {
                    let ch = channels.load(Ordering::Acquire);
                    let mono = f32le_bytes_to_mono(map.as_slice(), ch);
                    let wf = downsample_waveform(&mono, DEFAULT_WAVEFORM_LEN);
                    if let Ok(mut guard) = waveform_for_buf.lock() {
                        *guard = wf;
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });
    }

    Ok((bin, spectrum))
}

fn extract_spectrum_magnitudes(structure: &gst::StructureRef) -> Option<Vec<f32>> {
    if structure.name() != "spectrum" {
        return None;
    }
    let list = structure.get::<gst::List>("magnitude").ok()?;
    let mut mags = Vec::with_capacity(list.len());
    for value in list.iter() {
        mags.push(value.get::<f32>().ok()?);
    }
    Some(mags)
}

fn maybe_emit_duration(
    pipeline: &gst::Element,
    last_duration_ms: &AtomicU64,
    event_tx: &mpsc::UnboundedSender<AudioEvent>,
) {
    if let Some(duration) = pipeline.query_duration::<gst::ClockTime>() {
        let ms = duration.mseconds();
        let prev = last_duration_ms.swap(ms, Ordering::AcqRel);
        if prev != ms {
            let _ = event_tx.send(AudioEvent::DurationChanged(ms));
        }
    }
}

pub struct GStreamerEngine {
    pipeline: gst::Element,
    bus: gst::Bus,
    spectrum: gst::Element,
    current_headers: Arc<RwLock<BiliHeaders>>,
    visualizer_active: Arc<AtomicBool>,
    reset_spectrum: Arc<AtomicBool>,
    latest_waveform: Arc<Mutex<Vec<i8>>>,
    last_duration_ms: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
    bus_thread: Option<JoinHandle<()>>,
    event_tx: mpsc::UnboundedSender<AudioEvent>,
    visualizer_tx: watch::Sender<VisualizerFrame>,
}

impl GStreamerEngine {
    pub fn new() -> Result<(Self, mpsc::UnboundedReceiver<AudioEvent>)> {
        gst::init()
            .map_err(|e| BiliError::Playback(format!("failed to initialize GStreamer: {e}")))?;

        let pipeline = make_element("playbin3", "bilitune-playbin3")?;
        // Enable `download` progressive buffering so qtdemux runs in pull-mode on
        // Bilibili DASH fragmented MP4 (fMP4) audio streams, making seeking reliable.
        pipeline.set_property_from_str(
            "flags",
            "audio+soft-volume+download+buffering+force-filters",
        );

        let visualizer_active = Arc::new(AtomicBool::new(false));
        let reset_spectrum = Arc::new(AtomicBool::new(false));
        let latest_waveform = Arc::new(Mutex::new(Vec::new()));
        let last_duration_ms = Arc::new(AtomicU64::new(UNKNOWN_DURATION));
        let current_headers = Arc::new(RwLock::new(empty_headers()));
        let shutdown = Arc::new(AtomicBool::new(false));

        let (filter_bin, spectrum) = build_audio_filter_bin(
            Arc::clone(&visualizer_active),
            Arc::clone(&latest_waveform),
        )?;
        pipeline.set_property("audio-filter", &filter_bin);

        let headers_for_signal = Arc::clone(&current_headers);
        pipeline.connect("source-setup", false, move |values| {
            if let Some(src) = values.get(1).and_then(|v| v.get::<gst::Element>().ok()) {
                let headers = headers_for_signal
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                configure_http_source(&src, &headers);
            }
            None
        });

        let bus = pipeline
            .bus()
            .ok_or_else(|| BiliError::Playback("playbin3 has no message bus".into()))?;

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (visualizer_tx, _) = watch::channel(VisualizerFrame::default());

        let bus_for_thread = bus.clone();
        let pipeline_weak = pipeline.downgrade();
        let shutdown_for_thread = Arc::clone(&shutdown);
        let active_for_thread = Arc::clone(&visualizer_active);
        let reset_for_thread = Arc::clone(&reset_spectrum);
        let waveform_for_thread = Arc::clone(&latest_waveform);
        let duration_for_thread = Arc::clone(&last_duration_ms);
        let event_tx_for_thread = event_tx.clone();
        let vis_tx_for_thread = visualizer_tx.clone();

        let bus_thread = std::thread::Builder::new()
            .name("bilitune-gst-bus".into())
            .spawn(move || {
                let mut processor = SpectrumProcessor::new(DEFAULT_NUM_BARS, DEFAULT_FLOOR_DB);
                loop {
                    if shutdown_for_thread.load(Ordering::Acquire) {
                        break;
                    }
                    let Some(msg) = bus_for_thread.timed_pop(Some(BUS_POLL_TIMEOUT)) else {
                        continue;
                    };
                    if shutdown_for_thread.load(Ordering::Acquire) {
                        break;
                    }

                    match msg.view() {
                        gst::MessageView::Eos(_) => {
                            let _ = event_tx_for_thread.send(AudioEvent::EndOfStream);
                        }
                        gst::MessageView::Error(err) => {
                            let _ = event_tx_for_thread
                                .send(AudioEvent::Error(err.error().to_string()));
                        }
                        gst::MessageView::Buffering(buf) => {
                            let pct = buf.percent().clamp(0, 100) as u8;
                            let _ = event_tx_for_thread.send(AudioEvent::Buffering(pct));
                        }
                        gst::MessageView::DurationChanged(_) => {
                            if let Some(pipeline) = pipeline_weak.upgrade() {
                                maybe_emit_duration(
                                    &pipeline,
                                    &duration_for_thread,
                                    &event_tx_for_thread,
                                );
                            }
                        }
                        gst::MessageView::StateChanged(sc) => {
                            let Some(pipeline) = pipeline_weak.upgrade() else {
                                continue;
                            };
                            if msg.src() != Some(pipeline.upcast_ref())
                                || sc.pending() != gst::State::VoidPending
                                || sc.old() == sc.current()
                            {
                                continue;
                            }
                            let status = match sc.current() {
                                // `stop()` emits `Idle` explicitly because `auto-flush-bus` drops
                                // `-> Null` bus messages and `load_and_play()` resets internally.
                                gst::State::Null | gst::State::VoidPending => None,
                                gst::State::Ready => Some(PlaybackStatus::Loading),
                                gst::State::Paused => Some(PlaybackStatus::Paused),
                                gst::State::Playing => Some(PlaybackStatus::Playing),
                            };
                            if let Some(status) = status {
                                let _ = event_tx_for_thread.send(AudioEvent::StateChanged(status));
                                if matches!(status, PlaybackStatus::Paused | PlaybackStatus::Playing)
                                {
                                    maybe_emit_duration(
                                        &pipeline,
                                        &duration_for_thread,
                                        &event_tx_for_thread,
                                    );
                                }
                            }
                        }
                        gst::MessageView::Element(elem) => {
                            if !active_for_thread.load(Ordering::Acquire) {
                                continue;
                            }
                            let Some(structure) = elem.structure() else {
                                continue;
                            };
                            let Some(magnitudes) = extract_spectrum_magnitudes(structure) else {
                                continue;
                            };
                            if reset_for_thread.swap(false, Ordering::AcqRel) {
                                processor.reset();
                            }
                            let mut frame = processor.process_magnitudes(&magnitudes);
                            if let Ok(guard) = waveform_for_thread.lock() {
                                frame.waveform = guard.clone();
                            }
                            let _ = vis_tx_for_thread.send(frame);
                        }
                        _ => {}
                    }
                }
            })
            .map_err(|e| BiliError::Playback(format!("failed to spawn GStreamer bus thread: {e}")))?;

        Ok((
            Self {
                pipeline,
                bus,
                spectrum,
                current_headers,
                visualizer_active,
                reset_spectrum,
                latest_waveform,
                last_duration_ms,
                shutdown,
                bus_thread: Some(bus_thread),
                event_tx,
                visualizer_tx,
            },
            event_rx,
        ))
    }

    fn reset_visualizer_state(&self) {
        self.reset_spectrum.store(true, Ordering::Release);
        if let Ok(mut guard) = self.latest_waveform.lock() {
            guard.clear();
        }
        self.visualizer_tx.send_if_modified(|frame| {
            if frame.bars.is_empty() && frame.peaks.is_empty() && frame.waveform.is_empty() {
                false
            } else {
                *frame = VisualizerFrame::default();
                true
            }
        });
    }
}

impl AudioEngine for GStreamerEngine {
    fn load_and_play(&self, url: &str, headers: &BiliHeaders) -> Result<()> {
        if url.trim().is_empty() {
            return Err(BiliError::InvalidArgument(
                "audio URL must not be empty".into(),
            ));
        }

        self.pipeline
            .set_state(gst::State::Null)
            .map_err(|e| BiliError::Playback(format!("failed to reset pipeline: {e}")))?;

        {
            let mut current = self
                .current_headers
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *current = headers.clone();
        }

        self.reset_visualizer_state();
        self.last_duration_ms.store(UNKNOWN_DURATION, Ordering::Release);
        self.pipeline.set_property("uri", url);
        self.pipeline
            .set_state(gst::State::Playing)
            .map(|_| ())
            .map_err(|e| BiliError::Playback(format!("failed to start playback: {e}")))
    }

    fn play(&self) -> Result<()> {
        self.pipeline
            .set_state(gst::State::Playing)
            .map(|_| ())
            .map_err(|e| BiliError::Playback(format!("failed to resume playback: {e}")))
    }

    fn pause(&self) -> Result<()> {
        self.pipeline
            .set_state(gst::State::Paused)
            .map(|_| ())
            .map_err(|e| BiliError::Playback(format!("failed to pause playback: {e}")))
    }

    fn stop(&self) -> Result<()> {
        self.reset_visualizer_state();
        self.last_duration_ms.store(UNKNOWN_DURATION, Ordering::Release);
        self.pipeline
            .set_state(gst::State::Null)
            .map_err(|e| BiliError::Playback(format!("failed to stop playback: {e}")))?;
        let _ = self
            .event_tx
            .send(AudioEvent::StateChanged(PlaybackStatus::Idle));
        Ok(())
    }

    fn seek(&self, position_ms: u64) -> Result<()> {
        let target = gst::ClockTime::from_mseconds(position_ms);
        self.pipeline
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, target)
            .or_else(|_| {
                self.pipeline
                    .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, target)
            })
            .map_err(|e| BiliError::Playback(format!("seek to {position_ms}ms failed: {e}")))
    }

    fn set_volume(&self, volume: f64) -> Result<()> {
        let clamped = clamp_volume(volume);
        self.pipeline.set_property("volume", clamped);
        Ok(())
    }

    fn position_ms(&self) -> u64 {
        self.pipeline
            .query_position::<gst::ClockTime>()
            .map(|t| t.mseconds())
            .unwrap_or(0)
    }

    fn duration_ms(&self) -> Option<u64> {
        self.pipeline
            .query_duration::<gst::ClockTime>()
            .map(|t| t.mseconds())
    }

    fn set_visualizer_active(&self, active: bool) {
        self.visualizer_active.store(active, Ordering::Release);
        self.spectrum.set_property("post-messages", active);
        if !active {
            self.reset_visualizer_state();
        }
    }

    fn visualizer_rx(&self) -> watch::Receiver<VisualizerFrame> {
        self.visualizer_tx.subscribe()
    }
}

impl Drop for GStreamerEngine {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let wake =
            gst::message::Application::builder(gst::Structure::new_empty("bilitune-shutdown"))
                .build();
        let _ = self.bus.post(wake);
        if let Some(handle) = self.bus_thread.take() {
            let _ = handle.join();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_headers(cookie: Option<&str>) -> BiliHeaders {
        BiliHeaders {
            user_agent: "Mozilla/5.0 BiliTest".to_string(),
            referer: "https://www.bilibili.com/".to_string(),
            accept_language: "zh-CN,zh;q=0.9,en;q=0.8".to_string(),
            cookie: cookie.map(ToString::to_string),
        }
    }

    #[test]
    fn clamp_volume_bounds_and_handles_non_finite() {
        assert_eq!(clamp_volume(-1.0), 0.0);
        assert_eq!(clamp_volume(0.0), 0.0);
        assert_eq!(clamp_volume(0.75), 0.75);
        assert_eq!(clamp_volume(1.5), 1.5);
        assert_eq!(clamp_volume(3.0), 1.5);
        assert_eq!(clamp_volume(f64::NAN), 0.0);
        assert_eq!(clamp_volume(f64::NEG_INFINITY), 0.0);
        assert_eq!(clamp_volume(f64::INFINITY), 1.5);
    }

    #[test]
    fn configure_http_source_sets_user_agent_and_extra_headers_on_souphttpsrc() {
        gst::init().expect("gstreamer::init");
        let src = gst::ElementFactory::make("souphttpsrc")
            .build()
            .expect("souphttpsrc element");
        let headers = test_headers(Some("SESSDATA=abc; buvid3=xyz"));

        configure_http_source(&src, &headers);

        assert_eq!(src.property::<String>("user-agent"), "Mozilla/5.0 BiliTest");
        let extra = src.property::<gst::Structure>("extra-headers");
        assert_eq!(
            extra.get::<String>("Referer").ok().as_deref(),
            Some("https://www.bilibili.com/")
        );
        assert_eq!(
            extra.get::<String>("Origin").ok().as_deref(),
            Some("https://www.bilibili.com")
        );
        assert_eq!(
            extra.get::<String>("Accept-Language").ok().as_deref(),
            Some("zh-CN,zh;q=0.9,en;q=0.8")
        );
        assert_eq!(
            extra.get::<String>("Cookie").ok().as_deref(),
            Some("SESSDATA=abc; buvid3=xyz")
        );
    }

    #[test]
    fn configure_http_source_omits_empty_cookie_and_ignores_filesrc() {
        gst::init().expect("gstreamer::init");
        let src = gst::ElementFactory::make("souphttpsrc")
            .build()
            .expect("souphttpsrc element");
        configure_http_source(&src, &test_headers(None));
        let extra = src.property::<gst::Structure>("extra-headers");
        assert!(!extra.has_field("Cookie"));
        assert_eq!(
            extra.get::<String>("Referer").ok().as_deref(),
            Some("https://www.bilibili.com/")
        );
        assert_eq!(
            extra.get::<String>("Origin").ok().as_deref(),
            Some("https://www.bilibili.com")
        );

        let filesrc = gst::ElementFactory::make("filesrc")
            .build()
            .expect("filesrc element");
        configure_http_source(&filesrc, &test_headers(Some("SESSDATA=abc")));
    }

    #[test]
    fn gstreamer_engine_initializes_playbin3_and_toggles_visualizer() {
        let (engine, _events) = GStreamerEngine::new().expect("engine init");
        assert_eq!(engine.duration_ms(), None);
        assert_eq!(engine.position_ms(), 0);
        assert!(engine.pipeline.property::<Option<gst::Element>>("audio-filter").is_some());
        assert_eq!(engine.spectrum.property::<u32>("bands"), SPECTRUM_BANDS as u32);
        assert_eq!(engine.spectrum.property::<i32>("threshold"), DEFAULT_FLOOR_DB as i32);
        assert_eq!(engine.spectrum.property::<u64>("interval"), SPECTRUM_INTERVAL_NS);
        assert!(!engine.spectrum.property::<bool>("post-messages"));

        let rx = engine.visualizer_rx();
        assert!(rx.borrow().bars.is_empty());

        engine.set_visualizer_active(true);
        assert!(engine.spectrum.property::<bool>("post-messages"));
        assert!(engine.visualizer_active.load(Ordering::Acquire));

        engine.set_visualizer_active(false);
        assert!(!engine.spectrum.property::<bool>("post-messages"));
        assert!(!engine.visualizer_active.load(Ordering::Acquire));

        engine.set_volume(1.8).expect("set_volume clamps");
        assert_eq!(engine.pipeline.property::<f64>("volume"), 1.5);
        engine.stop().expect("stop");
    }

    #[test]
    fn stop_emits_idle_state_event_even_with_auto_flush_bus() {
        let (engine, mut events) = GStreamerEngine::new().expect("engine init");
        assert!(engine.pipeline.property::<bool>("auto-flush-bus"));

        // Transition Null -> Ready first so stop() triggers a real Ready -> Null flush.
        engine
            .pipeline
            .set_state(gst::State::Ready)
            .expect("ready state");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let mut saw_loading = false;
        while std::time::Instant::now() < deadline {
            match events.try_recv() {
                Ok(AudioEvent::StateChanged(PlaybackStatus::Loading)) => {
                    saw_loading = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        assert!(saw_loading, "expected Loading state after entering Ready");
        while events.try_recv().is_ok() {}

        engine.stop().expect("stop");

        let mut received = Vec::new();
        while let Ok(ev) = events.try_recv() {
            received.push(ev);
        }
        assert_eq!(received, vec![AudioEvent::StateChanged(PlaybackStatus::Idle)]);

        // Confirm the bus thread does not emit a duplicate Idle afterwards.
        std::thread::sleep(std::time::Duration::from_millis(80));
        while let Ok(ev) = events.try_recv() {
            assert_ne!(ev, AudioEvent::StateChanged(PlaybackStatus::Idle));
        }
    }

    #[test]
    fn audio_filter_bin_emits_spectrum_and_waveform_only_when_active() {
        gst::init().expect("gstreamer::init");
        let active = Arc::new(AtomicBool::new(true));
        let latest_waveform = Arc::new(Mutex::new(Vec::new()));
        let (filter_bin, spectrum) =
            build_audio_filter_bin(Arc::clone(&active), Arc::clone(&latest_waveform))
                .expect("filter bin");
        spectrum.set_property("post-messages", true);

        let pipeline = gst::Pipeline::new();
        let src = gst::ElementFactory::make("audiotestsrc")
            .property("num-buffers", 20_i32)
            .build()
            .expect("audiotestsrc");
        let sink = gst::ElementFactory::make("fakesink")
            .build()
            .expect("fakesink");

        pipeline
            .add_many([&src, filter_bin.upcast_ref(), &sink])
            .expect("add elements");
        gst::Element::link_many([&src, filter_bin.upcast_ref(), &sink]).expect("link elements");

        let bus = pipeline.bus().expect("bus");
        pipeline.set_state(gst::State::Playing).expect("playing");

        let mut spectrum_msgs = 0usize;
        let mut last_mag_len = 0usize;
        while let Some(msg) = bus.timed_pop(Some(gst::ClockTime::from_seconds(2))) {
            match msg.view() {
                gst::MessageView::Element(elem) => {
                    if let Some(mags) = elem.structure().and_then(extract_spectrum_magnitudes) {
                        spectrum_msgs += 1;
                        last_mag_len = mags.len();
                    }
                }
                gst::MessageView::Eos(_) => break,
                gst::MessageView::Error(err) => panic!("pipeline error: {}", err.error()),
                _ => {}
            }
        }
        pipeline.set_state(gst::State::Null).expect("null");

        assert!(spectrum_msgs > 0, "expected spectrum messages when active");
        assert_eq!(last_mag_len, SPECTRUM_BANDS);
        let wf = latest_waveform.lock().expect("waveform lock").clone();
        assert_eq!(wf.len(), DEFAULT_WAVEFORM_LEN);
        assert!(wf.iter().any(|&s| s != 0));

        // Now verify gating disables both spectrum messages and waveform probe work
        active.store(false, Ordering::Release);
        spectrum.set_property("post-messages", false);
        latest_waveform.lock().expect("waveform lock").clear();

        src.set_property("num-buffers", 10_i32);
        pipeline.set_state(gst::State::Playing).expect("playing");
        let mut gated_msgs = 0usize;
        while let Some(msg) = bus.timed_pop(Some(gst::ClockTime::from_seconds(2))) {
            match msg.view() {
                gst::MessageView::Element(elem) => {
                    if elem
                        .structure()
                        .and_then(extract_spectrum_magnitudes)
                        .is_some()
                    {
                        gated_msgs += 1;
                    }
                }
                gst::MessageView::Eos(_) => break,
                gst::MessageView::Error(err) => panic!("pipeline error: {}", err.error()),
                _ => {}
            }
        }
        pipeline.set_state(gst::State::Null).expect("null");

        assert_eq!(gated_msgs, 0);
        assert!(latest_waveform.lock().expect("waveform lock").is_empty());
    }
}

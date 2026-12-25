use bilimusic_core::models::VisualizerFrame;

pub const SPECTRUM_BANDS: usize = 48;
pub const DEFAULT_NUM_BARS: usize = 16;
pub const DEFAULT_FLOOR_DB: f32 = -72.0;
pub const DEFAULT_WAVEFORM_LEN: usize = 64;

const DECAY_FACTOR: f32 = 0.82;
const PEAK_HOLD_FRAMES: u8 = 10;
const PEAK_FALL_STEP: f32 = 4.0;
const SILENCE_SNAP_EPS: f32 = 0.5;

#[derive(Clone, Debug)]
pub struct SpectrumProcessor {
    num_bars: usize,
    floor_db: f32,
    bars: Vec<f32>,
    peaks: Vec<f32>,
    peak_hold: Vec<u8>,
}

impl SpectrumProcessor {
    pub fn new(num_bars: usize, floor_db: f32) -> Self {
        Self {
            num_bars,
            floor_db,
            bars: vec![0.0; num_bars],
            peaks: vec![0.0; num_bars],
            peak_hold: vec![0; num_bars],
        }
    }

    pub fn process_magnitudes(&mut self, magnitudes_db: &[f32]) -> VisualizerFrame {
        let mut out_bars = Vec::with_capacity(self.num_bars);
        let mut out_peaks = Vec::with_capacity(self.num_bars);

        for i in 0..self.num_bars {
            let target = if magnitudes_db.is_empty() {
                0.0
            } else {
                let (start, end) = log_bin_range(i, self.num_bars, magnitudes_db.len());
                let max_level = magnitudes_db[start..end]
                    .iter()
                    .map(|&db| db_to_level(db, self.floor_db))
                    .fold(0.0_f32, f32::max);
                max_level
            };

            if target >= self.bars[i] {
                self.bars[i] = target;
            } else {
                let decayed = (self.bars[i] * DECAY_FACTOR).max(target);
                self.bars[i] = if decayed < SILENCE_SNAP_EPS && target == 0.0 {
                    0.0
                } else {
                    decayed
                };
            }

            if self.bars[i] >= self.peaks[i] {
                self.peaks[i] = self.bars[i];
                self.peak_hold[i] = PEAK_HOLD_FRAMES;
            } else if self.peak_hold[i] > 0 {
                self.peak_hold[i] -= 1;
            } else {
                self.peaks[i] = (self.peaks[i] - PEAK_FALL_STEP).max(self.bars[i]);
            }

            out_bars.push(self.bars[i].round().clamp(0.0, 255.0) as u8);
            out_peaks.push(self.peaks[i].round().clamp(0.0, 255.0) as u8);
        }

        VisualizerFrame {
            bars: out_bars,
            peaks: out_peaks,
            waveform: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.bars.fill(0.0);
        self.peaks.fill(0.0);
        self.peak_hold.fill(0);
    }
}

fn log_bin_range(bar_index: usize, num_bars: usize, band_count: usize) -> (usize, usize) {
    let base = (band_count as f32) + 1.0;
    let t0 = bar_index as f32 / num_bars as f32;
    let t1 = (bar_index + 1) as f32 / num_bars as f32;
    let start = ((base.powf(t0) - 1.0).floor() as usize).min(band_count - 1);
    let end = ((base.powf(t1) - 1.0).ceil() as usize)
        .max(start + 1)
        .min(band_count);
    (start, end)
}

fn db_to_level(db: f32, floor_db: f32) -> f32 {
    if !db.is_finite() || !floor_db.is_finite() || floor_db >= 0.0 {
        return 0.0;
    }
    ((db - floor_db) / -floor_db).clamp(0.0, 1.0) * 255.0
}

pub fn downsample_waveform(samples: &[f32], target_len: usize) -> Vec<i8> {
    if target_len == 0 {
        return Vec::new();
    }
    if samples.is_empty() {
        return vec![0; target_len];
    }

    let len = samples.len();
    let mut out = Vec::with_capacity(target_len);
    for i in 0..target_len {
        let start = (i * len / target_len).min(len - 1);
        let end = ((i + 1) * len / target_len).max(start + 1).min(len);
        let mut strongest = 0.0_f32;
        for &sample in &samples[start..end] {
            if !sample.is_finite() {
                continue;
            }
            if sample.abs() > strongest.abs() {
                strongest = sample;
            }
        }
        out.push((strongest.clamp(-1.0, 1.0) * 127.0).round() as i8);
    }
    out
}

pub fn f32le_bytes_to_mono(bytes: &[u8], channels: usize) -> Vec<f32> {
    let ch = channels.max(1);
    let frame_bytes = ch * std::mem::size_of::<f32>();
    let inv_ch = 1.0 / ch as f32;
    let mut mono = Vec::with_capacity(bytes.len() / frame_bytes);

    for frame in bytes.chunks_exact(frame_bytes) {
        let mut sum = 0.0_f32;
        for &sample_bytes in frame.as_chunks::<4>().0 {
            let sample = f32::from_le_bytes(sample_bytes);
            if sample.is_finite() {
                sum += sample;
            }
        }
        mono.push(sum * inv_ch);
    }

    mono
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrum_processor_applies_fast_attack_slow_decay_and_peak_hold() {
        let mut proc = SpectrumProcessor::new(16, -72.0);
        let loud = vec![-12.0_f32; 48];
        let frame1 = proc.process_magnitudes(&loud);
        assert_eq!(frame1.bars.len(), 16);
        assert_eq!(frame1.peaks.len(), 16);
        assert!(frame1.bars.iter().all(|&b| b > 180));
        assert_eq!(frame1.peaks, frame1.bars);

        let silent = vec![-72.0_f32; 48];
        let frame2 = proc.process_magnitudes(&silent);
        // Slow decay means bars drop gradually rather than snapping immediately to 0
        assert!(frame2.bars[0] > 0 && frame2.bars[0] < frame1.bars[0]);
        assert!(frame2.peaks[0] >= frame2.bars[0]);
        // Peak holds steady on the first silent frame
        assert_eq!(frame2.peaks[0], frame1.peaks[0]);
    }

    #[test]
    fn spectrum_processor_uses_log_binning_and_reaches_silence_floor() {
        let mut proc = SpectrumProcessor::new(16, -72.0);
        let mut bass_only = vec![-72.0_f32; 48];
        bass_only[0] = 0.0;
        let frame = proc.process_magnitudes(&bass_only);
        assert_eq!(frame.bars[0], 255);
        assert_eq!(frame.bars[15], 0);

        let mut treble_only = vec![-72.0_f32; 48];
        treble_only[47] = 0.0;
        proc.reset();
        let frame_treble = proc.process_magnitudes(&treble_only);
        assert_eq!(frame_treble.bars[0], 0);
        assert_eq!(frame_treble.bars[15], 255);

        // Repeated silent frames decay completely to 0
        let silent = vec![-72.0_f32; 48];
        let mut last = frame_treble;
        for _ in 0..80 {
            last = proc.process_magnitudes(&silent);
        }
        assert!(last.bars.iter().all(|&b| b == 0));
        assert!(last.peaks.iter().all(|&p| p == 0));
    }

    #[test]
    fn spectrum_processor_handles_empty_and_non_finite_values() {
        let mut proc = SpectrumProcessor::new(16, -72.0);
        let empty = proc.process_magnitudes(&[]);
        assert_eq!(empty.bars, vec![0; 16]);
        assert_eq!(empty.peaks, vec![0; 16]);

        let weird = vec![f32::NAN, f32::NEG_INFINITY, f32::INFINITY, -100.0];
        let frame = proc.process_magnitudes(&weird);
        assert_eq!(frame.bars.len(), 16);
        assert!(frame.bars.iter().all(|&b| b == 0));
    }

    #[test]
    fn waveform_downsampler_produces_fixed_64_samples() {
        let pcm: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.1).sin()).collect();
        let wf = downsample_waveform(&pcm, 64);
        assert_eq!(wf.len(), 64);
        assert!(wf.iter().any(|&v| v > 100));
        assert!(wf.iter().any(|&v| v < -100));
    }

    #[test]
    fn waveform_downsampler_handles_edge_cases_and_clamps() {
        assert!(downsample_waveform(&[0.5, -0.5], 0).is_empty());
        assert_eq!(downsample_waveform(&[], 8), vec![0; 8]);
        let clipped = downsample_waveform(&[2.5, -3.0, f32::NAN], 3);
        assert_eq!(clipped, vec![127, -127, 0]);
        let short = downsample_waveform(&[0.5, -0.5], 4);
        assert_eq!(short.len(), 4);
    }

    #[test]
    fn f32le_bytes_to_mono_downmixes_stereo_safely() {
        let mut bytes = Vec::new();
        for sample in [1.0_f32, -0.5, 0.25, 0.75] {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        // Append trailing incomplete bytes to verify truncation safety
        bytes.extend_from_slice(&[0x01, 0x02]);
        let mono = f32le_bytes_to_mono(&bytes, 2);
        assert_eq!(mono, vec![0.25, 0.5]);
    }
}

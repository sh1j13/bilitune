use std::collections::VecDeque;

use bilimusic_core::models::{VisualizerFrame, VisualizerMode};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

pub use bilimusic_core::models::ThemePreset as ColorPalette;

pub const SPECTROGRAM_HISTORY_CAP: usize = 240;
const AGC_FLOOR: f32 = 0.18;
const AGC_DECAY_FACTOR: f32 = 0.96;

const BAR_CHARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

pub const ALL_THEMES: [ColorPalette; 6] = [
    ColorPalette::AppleRose,
    ColorPalette::CatppuccinMocha,
    ColorPalette::Nord,
    ColorPalette::Gruvbox,
    ColorPalette::CyberNeon,
    ColorPalette::TerminalNative,
];

pub const ALL_VISUALIZER_MODES: [VisualizerMode; 4] = [
    VisualizerMode::SpectrumBars,
    VisualizerMode::MirrorSpectrum,
    VisualizerMode::Waveform,
    VisualizerMode::Spectrogram,
];

pub fn theme_label(preset: ColorPalette) -> &'static str {
    match preset {
        ColorPalette::AppleRose => "苹果玫瑰",
        ColorPalette::CatppuccinMocha => "摩卡紫粉",
        ColorPalette::Nord => "北欧极光",
        ColorPalette::Gruvbox => "复古琥珀",
        ColorPalette::CyberNeon => "赛博霓虹",
        ColorPalette::TerminalNative => "终端原生",
    }
}

pub fn next_theme(preset: ColorPalette) -> ColorPalette {
    let idx = ALL_THEMES.iter().position(|&t| t == preset).unwrap_or(0);
    ALL_THEMES[(idx + 1) % ALL_THEMES.len()]
}

pub fn prev_theme(preset: ColorPalette) -> ColorPalette {
    let idx = ALL_THEMES.iter().position(|&t| t == preset).unwrap_or(0);
    ALL_THEMES[(idx + ALL_THEMES.len() - 1) % ALL_THEMES.len()]
}

pub fn visualizer_mode_label(mode: VisualizerMode) -> &'static str {
    match mode {
        VisualizerMode::SpectrumBars => "柱状频谱",
        VisualizerMode::MirrorSpectrum => "对称频谱",
        VisualizerMode::Waveform => "实时波形",
        VisualizerMode::Spectrogram => "频谱瀑布",
    }
}

pub fn next_visualizer_mode(mode: VisualizerMode) -> VisualizerMode {
    let idx = ALL_VISUALIZER_MODES
        .iter()
        .position(|&m| m == mode)
        .unwrap_or(0);
    ALL_VISUALIZER_MODES[(idx + 1) % ALL_VISUALIZER_MODES.len()]
}

pub fn prev_visualizer_mode(mode: VisualizerMode) -> VisualizerMode {
    let idx = ALL_VISUALIZER_MODES
        .iter()
        .position(|&m| m == mode)
        .unwrap_or(0);
    ALL_VISUALIZER_MODES[(idx + ALL_VISUALIZER_MODES.len() - 1) % ALL_VISUALIZER_MODES.len()]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeColors {
    pub bg: Color,
    pub surface: Color,
    pub border: Color,
    pub border_focused: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub accent_alt: Color,
    pub active_bg: Color,
    pub active_fg: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub vis_low: Color,
    pub vis_mid: Color,
    pub vis_high: Color,
    pub peak: Color,
    pub native_ansi: bool,
}

impl ThemeColors {
    pub fn bar_color(&self, ratio: f32) -> Color {
        let t = ratio.clamp(0.0, 1.0);
        if self.native_ansi {
            return if t < 0.45 {
                self.vis_low
            } else if t < 0.8 {
                self.vis_mid
            } else {
                self.vis_high
            };
        }
        if t < 0.5 {
            lerp_color(self.vis_low, self.vis_mid, t * 2.0)
        } else {
            lerp_color(self.vis_mid, self.vis_high, (t - 0.5) * 2.0)
        }
    }

    /// 2D TrueColor gradient combining vertical bar height and horizontal frequency band.
    pub fn bar_color_2d(&self, freq_ratio: f32, height_ratio: f32) -> Color {
        let f = freq_ratio.clamp(0.0, 1.0);
        let h = height_ratio.clamp(0.0, 1.0);
        if self.native_ansi {
            return self.bar_color((h * 0.78 + f * 0.22).clamp(0.0, 1.0));
        }
        let vertical = self.bar_color(h);
        let spectral = self.bar_color((h * 0.65 + f * 0.35).clamp(0.0, 1.0));
        let blended = lerp_color(vertical, spectral, 0.55);
        if h > 0.84 {
            lerp_color(blended, self.peak, ((h - 0.84) / 0.16) * 0.28)
        } else {
            blended
        }
    }

    pub fn heat_color(&self, intensity: u8) -> Color {
        if intensity < 8 {
            return self.bg;
        }
        let t = intensity as f32 / 255.0;
        if self.native_ansi {
            return if t < 0.3 {
                Color::DarkGray
            } else if t < 0.55 {
                self.vis_low
            } else if t < 0.8 {
                self.vis_mid
            } else {
                self.vis_high
            };
        }
        if t < 0.35 {
            lerp_color(self.surface, self.vis_low, t / 0.35)
        } else if t < 0.7 {
            lerp_color(self.vis_low, self.vis_mid, (t - 0.35) / 0.35)
        } else {
            lerp_color(self.vis_mid, self.peak, (t - 0.7) / 0.3)
        }
    }
}

pub fn theme_colors(preset: ColorPalette) -> ThemeColors {
    match preset {
        ColorPalette::AppleRose => ThemeColors {
            bg: Color::Rgb(20, 20, 24),
            surface: Color::Rgb(30, 30, 36),
            border: Color::Rgb(62, 62, 74),
            border_focused: Color::Rgb(250, 36, 60),
            text: Color::Rgb(245, 245, 248),
            text_secondary: Color::Rgb(178, 178, 190),
            text_muted: Color::Rgb(120, 120, 134),
            accent: Color::Rgb(250, 36, 60),
            accent_alt: Color::Rgb(255, 138, 101),
            active_bg: Color::Rgb(56, 26, 36),
            active_fg: Color::Rgb(255, 244, 246),
            success: Color::Rgb(110, 220, 150),
            warning: Color::Rgb(255, 200, 100),
            error: Color::Rgb(255, 86, 98),
            vis_low: Color::Rgb(250, 36, 60),
            vis_mid: Color::Rgb(255, 126, 95),
            vis_high: Color::Rgb(255, 214, 112),
            peak: Color::Rgb(255, 248, 232),
            native_ansi: false,
        },
        ColorPalette::CatppuccinMocha => ThemeColors {
            bg: Color::Rgb(30, 30, 46),
            surface: Color::Rgb(49, 50, 68),
            border: Color::Rgb(88, 91, 112),
            border_focused: Color::Rgb(203, 166, 247),
            text: Color::Rgb(205, 214, 244),
            text_secondary: Color::Rgb(178, 186, 214),
            text_muted: Color::Rgb(147, 153, 178),
            accent: Color::Rgb(203, 166, 247),
            accent_alt: Color::Rgb(137, 220, 235),
            active_bg: Color::Rgb(69, 71, 90),
            active_fg: Color::Rgb(245, 224, 220),
            success: Color::Rgb(166, 227, 161),
            warning: Color::Rgb(249, 226, 175),
            error: Color::Rgb(243, 139, 168),
            vis_low: Color::Rgb(137, 180, 250),
            vis_mid: Color::Rgb(203, 166, 247),
            vis_high: Color::Rgb(245, 194, 231),
            peak: Color::Rgb(250, 179, 135),
            native_ansi: false,
        },
        ColorPalette::Nord => ThemeColors {
            bg: Color::Rgb(46, 52, 64),
            surface: Color::Rgb(59, 66, 82),
            border: Color::Rgb(76, 86, 106),
            border_focused: Color::Rgb(136, 192, 208),
            text: Color::Rgb(236, 239, 244),
            text_secondary: Color::Rgb(196, 206, 222),
            text_muted: Color::Rgb(152, 166, 189),
            accent: Color::Rgb(136, 192, 208),
            accent_alt: Color::Rgb(129, 161, 193),
            active_bg: Color::Rgb(67, 76, 94),
            active_fg: Color::Rgb(236, 239, 244),
            success: Color::Rgb(163, 190, 140),
            warning: Color::Rgb(235, 203, 139),
            error: Color::Rgb(191, 97, 106),
            vis_low: Color::Rgb(94, 129, 172),
            vis_mid: Color::Rgb(136, 192, 208),
            vis_high: Color::Rgb(163, 190, 140),
            peak: Color::Rgb(235, 203, 139),
            native_ansi: false,
        },
        ColorPalette::Gruvbox => ThemeColors {
            bg: Color::Rgb(40, 40, 40),
            surface: Color::Rgb(60, 56, 54),
            border: Color::Rgb(102, 92, 84),
            border_focused: Color::Rgb(254, 128, 25),
            text: Color::Rgb(235, 219, 178),
            text_secondary: Color::Rgb(204, 189, 156),
            text_muted: Color::Rgb(168, 153, 132),
            accent: Color::Rgb(254, 128, 25),
            accent_alt: Color::Rgb(250, 189, 47),
            active_bg: Color::Rgb(80, 73, 69),
            active_fg: Color::Rgb(251, 241, 199),
            success: Color::Rgb(184, 187, 38),
            warning: Color::Rgb(250, 189, 47),
            error: Color::Rgb(251, 73, 52),
            vis_low: Color::Rgb(142, 192, 124),
            vis_mid: Color::Rgb(250, 189, 47),
            vis_high: Color::Rgb(254, 128, 25),
            peak: Color::Rgb(251, 73, 52),
            native_ansi: false,
        },
        ColorPalette::CyberNeon => ThemeColors {
            bg: Color::Rgb(8, 13, 22),
            surface: Color::Rgb(14, 23, 38),
            border: Color::Rgb(41, 56, 82),
            border_focused: Color::Rgb(82, 124, 255),
            text: Color::Rgb(232, 238, 249),
            text_secondary: Color::Rgb(174, 187, 208),
            text_muted: Color::Rgb(145, 160, 184),
            accent: Color::Rgb(57, 220, 232),
            accent_alt: Color::Rgb(163, 92, 255),
            active_bg: Color::Rgb(23, 39, 74),
            active_fg: Color::Rgb(232, 238, 249),
            success: Color::Rgb(57, 217, 154),
            warning: Color::Rgb(255, 214, 0),
            error: Color::Rgb(228, 91, 196),
            vis_low: Color::Rgb(43, 217, 221),
            vis_mid: Color::Rgb(78, 120, 255),
            vis_high: Color::Rgb(194, 93, 241),
            peak: Color::Rgb(232, 238, 249),
            native_ansi: false,
        },
        ColorPalette::TerminalNative => ThemeColors {
            bg: Color::Reset,
            surface: Color::Reset,
            border: Color::DarkGray,
            border_focused: Color::Cyan,
            text: Color::Reset,
            text_secondary: Color::Gray,
            text_muted: Color::DarkGray,
            accent: Color::Cyan,
            accent_alt: Color::Magenta,
            active_bg: Color::DarkGray,
            active_fg: Color::White,
            success: Color::Green,
            warning: Color::Yellow,
            error: Color::Red,
            vis_low: Color::Green,
            vis_mid: Color::Yellow,
            vis_high: Color::Red,
            peak: Color::White,
            native_ansi: true,
        },
    }
}

pub(crate) fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    match (a, b) {
        (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) => Color::Rgb(
            (ar as f32 + (br as f32 - ar as f32) * t).round() as u8,
            (ag as f32 + (bg as f32 - ag as f32) * t).round() as u8,
            (ab as f32 + (bb as f32 - ab as f32) * t).round() as u8,
        ),
        _ => b,
    }
}

/// Gentle high-frequency tilt so mid/treble bands stay lively without bass saturation.
pub fn freq_tilt(freq_ratio: f32) -> f32 {
    1.0 + 0.85 * freq_ratio.clamp(0.0, 1.0).powf(0.8)
}

/// Fixed bar geometry for spectrum renderers: returns `(bar_width, gap, bar_count)`.
pub fn bar_geometry(width: usize) -> (usize, usize, usize) {
    if width == 0 {
        return (0, 0, 0);
    }
    let (bar_width, gap) = if width >= 36 {
        (2, 1)
    } else if width >= 16 {
        (1, 1)
    } else {
        (1, 0)
    };
    let stride = bar_width + gap;
    let bar_count = ((width + gap) / stride).max(1);
    (bar_width, gap, bar_count)
}

#[derive(Clone, Debug)]
pub struct VisualizerState {
    pub mode: VisualizerMode,
    pub palette: ColorPalette,
    pub latest: VisualizerFrame,
    pub history: VecDeque<Vec<u8>>,
    pub agc_peak: f32,
}

impl VisualizerState {
    pub fn new(mode: VisualizerMode, palette: ColorPalette) -> Self {
        Self {
            mode,
            palette,
            latest: VisualizerFrame::default(),
            history: VecDeque::with_capacity(SPECTROGRAM_HISTORY_CAP),
            agc_peak: 0.35,
        }
    }

    pub fn push_frame(&mut self, frame: VisualizerFrame) {
        if !frame.bars.is_empty() {
            if self.history.len() >= SPECTROGRAM_HISTORY_CAP {
                self.history.pop_front();
            }
            self.history.push_back(frame.bars.clone());

            let len = frame.bars.len();
            let mut frame_peak = 0.0_f32;
            for (i, &val) in frame.bars.iter().enumerate() {
                let ratio = if len > 1 {
                    i as f32 / (len - 1) as f32
                } else {
                    0.0
                };
                let tilted = (val as f32 / 255.0) * freq_tilt(ratio);
                if tilted > frame_peak {
                    frame_peak = tilted;
                }
            }
            if frame_peak > self.agc_peak {
                self.agc_peak = frame_peak;
            } else {
                self.agc_peak *= AGC_DECAY_FACTOR;
            }
            self.agc_peak = self.agc_peak.max(AGC_FLOOR);
        }
        self.latest = frame;
    }

    /// Linearly interpolate `values` at normalized frequency `freq_ratio` (`0.0..=1.0`),
    /// apply high-frequency tilt, and normalize against the sliding AGC peak envelope.
    pub fn sample_normalized(&self, values: &[u8], freq_ratio: f32) -> f32 {
        let raw = sample_u8_interp_ratio(values, freq_ratio);
        if raw <= 0.0 {
            return 0.0;
        }
        let tilted = raw * freq_tilt(freq_ratio);
        (tilted / self.agc_peak.max(AGC_FLOOR)).clamp(0.0, 1.0)
    }

    pub fn cycle_mode(&mut self) -> VisualizerMode {
        self.mode = next_visualizer_mode(self.mode);
        self.mode
    }

    pub fn set_palette(&mut self, palette: ColorPalette) {
        self.palette = palette;
    }
}

pub fn render_visualizer(state: &VisualizerState, area: Rect, buf: &mut Buffer) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let colors = theme_colors(state.palette);
    match state.mode {
        VisualizerMode::SpectrumBars => render_spectrum_bars(state, &colors, area, buf),
        VisualizerMode::MirrorSpectrum => render_mirror_spectrum(state, &colors, area, buf),
        VisualizerMode::Waveform => render_waveform(state, &colors, area, buf),
        VisualizerMode::Spectrogram => render_spectrogram(state, &colors, area, buf),
    }
}

fn sample_u8(values: &[u8], idx: usize, total: usize) -> u8 {
    if values.is_empty() || total == 0 {
        return 0;
    }
    let pos = (idx as f32 + 0.5) * values.len() as f32 / total as f32;
    let i = (pos.floor() as usize).min(values.len() - 1);
    values[i]
}

fn sample_u8_interp_ratio(values: &[u8], ratio: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    if values.len() == 1 {
        return values[0] as f32 / 255.0;
    }
    let pos = ratio.clamp(0.0, 1.0) * (values.len() - 1) as f32;
    let i0 = (pos.floor() as usize).min(values.len() - 1);
    let i1 = (i0 + 1).min(values.len() - 1);
    let frac = pos - i0 as f32;
    let v0 = values[i0] as f32;
    let v1 = values[i1] as f32;
    ((v0 + (v1 - v0) * frac) / 255.0).clamp(0.0, 1.0)
}

fn sample_i8_interp(values: &[i8], idx: usize, total: usize) -> f32 {
    if values.is_empty() || total == 0 {
        return 0.0;
    }
    if values.len() == 1 || total == 1 {
        return values[0] as f32 / 127.0;
    }
    let pos = idx as f32 * (values.len() - 1) as f32 / (total - 1) as f32;
    let i0 = (pos.floor() as usize).min(values.len() - 1);
    let i1 = (i0 + 1).min(values.len() - 1);
    let frac = pos - i0 as f32;
    let v0 = values[i0] as f32 / 127.0;
    let v1 = values[i1] as f32 / 127.0;
    (v0 + (v1 - v0) * frac).clamp(-1.0, 1.0)
}

fn render_spectrum_bars(
    state: &VisualizerState,
    colors: &ThemeColors,
    area: Rect,
    buf: &mut Buffer,
) {
    let w = area.width as usize;
    let h = area.height as usize;
    let (bar_width, gap, bar_count) = bar_geometry(w);
    if bar_count == 0 {
        return;
    }
    let stride = bar_width + gap;
    let used_width = bar_count * stride - gap;
    let left_pad = w.saturating_sub(used_width) / 2;

    for b in 0..bar_count {
        let base_col = left_pad + b * stride;
        if base_col >= w {
            break;
        }
        let freq_ratio = if bar_count > 1 {
            b as f32 / (bar_count - 1) as f32
        } else {
            0.0
        };
        let bar_val = state.sample_normalized(&state.latest.bars, freq_ratio);
        let peak_val = state.sample_normalized(&state.latest.peaks, freq_ratio);

        let bar_eighths = (bar_val * (h * 8) as f32).round() as usize;
        let full_rows = bar_eighths / 8;
        let rem = bar_eighths % 8;

        for row_from_bottom in 0..h {
            let y = area.y + (h - 1 - row_from_bottom) as u16;
            let height_ratio = (row_from_bottom as f32 + 0.5) / h as f32;
            let color = colors.bar_color_2d(freq_ratio, height_ratio);
            let ch = if row_from_bottom < full_rows {
                Some('█')
            } else if row_from_bottom == full_rows && rem > 0 {
                Some(BAR_CHARS[rem])
            } else {
                None
            };
            if let Some(ch) = ch {
                for dx in 0..bar_width {
                    if base_col + dx < w {
                        buf[(area.x + (base_col + dx) as u16, y)]
                            .set_char(ch)
                            .set_fg(color);
                    }
                }
            }
        }

        if peak_val > 0.03 && h >= 2 {
            let peak_row = ((peak_val * (h - 1) as f32).round() as usize).min(h - 1);
            if peak_row > full_rows || (peak_row == full_rows && rem == 0) {
                let y = area.y + (h - 1 - peak_row) as u16;
                for dx in 0..bar_width {
                    if base_col + dx < w {
                        buf[(area.x + (base_col + dx) as u16, y)]
                            .set_char('▔')
                            .set_fg(colors.peak);
                    }
                }
            }
        }
    }
}

fn render_mirror_spectrum(
    state: &VisualizerState,
    colors: &ThemeColors,
    area: Rect,
    buf: &mut Buffer,
) {
    let w = area.width as usize;
    let h = area.height as usize;
    if h == 1 {
        render_spectrum_bars(state, colors, area, buf);
        return;
    }

    let (bar_width, gap, bar_count) = bar_geometry(w);
    if bar_count == 0 {
        return;
    }
    let stride = bar_width + gap;
    let used_width = bar_count * stride - gap;
    let left_pad = w.saturating_sub(used_width) / 2;

    let mid_top = h / 2;
    let lower_rows = h - mid_top;
    let center = (bar_count as f32 - 1.0) / 2.0;

    for b in 0..bar_count {
        let base_col = left_pad + b * stride;
        if base_col >= w {
            break;
        }
        // Bass in the center, treble radiating symmetrically outward left & right.
        let freq_ratio = if center > 0.0 {
            ((b as f32 - center).abs() / center).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bar_val = state.sample_normalized(&state.latest.bars, freq_ratio);

        // Upper half (growing upward from mid_top - 1 toward 0)
        if mid_top > 0 {
            let up_eighths = (bar_val * (mid_top * 8) as f32).round() as usize;
            let up_full = up_eighths / 8;
            let up_rem = up_eighths % 8;
            for r in 0..mid_top {
                let y = area.y + (mid_top - 1 - r) as u16;
                let ratio = (r as f32 + 0.5) / mid_top as f32;
                let color = colors.bar_color_2d(freq_ratio, ratio);
                let (ch, fg) = if r < up_full {
                    (Some('█'), color)
                } else if r == up_full && up_rem > 0 {
                    (Some(BAR_CHARS[up_rem]), color)
                } else if r == 0 && bar_val <= 0.01 {
                    (Some('─'), colors.border)
                } else {
                    (None, color)
                };
                if let Some(ch) = ch {
                    for dx in 0..bar_width {
                        if base_col + dx < w {
                            buf[(area.x + (base_col + dx) as u16, y)]
                                .set_char(ch)
                                .set_fg(fg);
                        }
                    }
                }
            }
        }

        // Lower half (growing downward from mid_top toward h - 1)
        let down_units = bar_val * lower_rows as f32;
        let down_full = down_units.floor() as usize;
        let down_frac = down_units - down_full as f32;
        for r in 0..lower_rows {
            let y = area.y + (mid_top + r) as u16;
            let ratio = (r as f32 + 0.5) / lower_rows.max(1) as f32;
            let color = colors.bar_color_2d(freq_ratio, ratio);
            let ch = if r < down_full {
                Some('█')
            } else if r == down_full && down_frac >= 0.35 {
                Some('▀')
            } else if r == down_full && down_frac >= 0.1 {
                Some('▔')
            } else {
                None
            };
            if let Some(ch) = ch {
                for dx in 0..bar_width {
                    if base_col + dx < w {
                        buf[(area.x + (base_col + dx) as u16, y)]
                            .set_char(ch)
                            .set_fg(color);
                    }
                }
            }
        }
    }
}

fn render_waveform(state: &VisualizerState, colors: &ThemeColors, area: Rect, buf: &mut Buffer) {
    let w = area.width as usize;
    let h = area.height as usize;
    let dot_w = w * 2;
    let dot_h = h * 4;
    if dot_w == 0 || dot_h == 0 {
        return;
    }

    let mut masks = vec![0u8; w * h];
    let mut max_amp = vec![0.0_f32; w * h];
    let center_dot = (dot_h - 1) as f32 / 2.0;

    let samples = &state.latest.waveform;
    let mut prev_y: Option<usize> = None;

    for dx in 0..dot_w {
        let amp = sample_i8_interp(samples, dx, dot_w);
        let target_y = (center_dot - amp * center_dot)
            .round()
            .clamp(0.0, (dot_h - 1) as f32) as usize;
        let (y_start, y_end) = match prev_y {
            Some(py) => (py.min(target_y), py.max(target_y)),
            None => (target_y, target_y),
        };
        prev_y = Some(target_y);

        for dy in y_start..=y_end {
            let cx = dx / 2;
            let cy = dy / 4;
            let idx = cy * w + cx;
            masks[idx] |= braille_bit(dx % 2, dy % 4);
            let dist = ((dy as f32 - center_dot).abs() / center_dot.max(1.0)).clamp(0.0, 1.0);
            if dist > max_amp[idx] {
                max_amp[idx] = dist;
            }
        }
    }

    for cy in 0..h {
        for cx in 0..w {
            let idx = cy * w + cx;
            let mask = masks[idx];
            if mask == 0 {
                continue;
            }
            let ch = char::from_u32(0x2800 + mask as u32).unwrap_or('·');
            let freq_ratio = if w > 1 {
                cx as f32 / (w - 1) as f32
            } else {
                0.0
            };
            let color = colors.bar_color_2d(freq_ratio, max_amp[idx]);
            buf[(area.x + cx as u16, area.y + cy as u16)]
                .set_char(ch)
                .set_fg(color);
        }
    }
}

fn braille_bit(sub_x: usize, sub_y: usize) -> u8 {
    match (sub_x, sub_y) {
        (0, 0) => 0x01,
        (0, 1) => 0x02,
        (0, 2) => 0x04,
        (1, 0) => 0x08,
        (1, 1) => 0x10,
        (1, 2) => 0x20,
        (0, 3) => 0x40,
        (1, 3) => 0x80,
        _ => 0,
    }
}

fn render_spectrogram(
    state: &VisualizerState,
    colors: &ThemeColors,
    area: Rect,
    buf: &mut Buffer,
) {
    let w = area.width as usize;
    let h = area.height as usize;
    let freq_rows = h * 2;
    let hist_len = state.history.len();
    let offset = w.saturating_sub(hist_len);
    let start_hist = hist_len.saturating_sub(w);

    for col in 0..w {
        let x = area.x + col as u16;
        if col < offset {
            for row in 0..h {
                buf[(x, area.y + row as u16)]
                    .set_char(' ')
                    .set_bg(colors.bg);
            }
            continue;
        }
        let hist_idx = start_hist + (col - offset);
        let Some(bars) = state.history.get(hist_idx) else {
            continue;
        };

        for row in 0..h {
            // High frequencies at top, low frequencies at bottom.
            let top_freq_idx = (h - 1 - row) * 2 + 1;
            let bot_freq_idx = (h - 1 - row) * 2;
            let top_val = sample_u8(bars, top_freq_idx, freq_rows);
            let bot_val = sample_u8(bars, bot_freq_idx, freq_rows);
            let top_color = colors.heat_color(top_val);
            let bot_color = colors.heat_color(bot_val);
            buf[(x, area.y + row as u16)]
                .set_char('▀')
                .set_fg(top_color)
                .set_bg(bot_color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_visualizer_modes_render_without_panic_on_narrow_and_wide_areas() {
        let frame = VisualizerFrame {
            bars: vec![120; 48],
            peaks: vec![180; 48],
            waveform: vec![40, -40].into_iter().cycle().take(64).collect(),
        };
        let mut state = VisualizerState::new(VisualizerMode::SpectrumBars, ColorPalette::AppleRose);
        state.push_frame(frame);

        for mode in [
            VisualizerMode::SpectrumBars,
            VisualizerMode::MirrorSpectrum,
            VisualizerMode::Waveform,
            VisualizerMode::Spectrogram,
        ] {
            state.mode = mode;
            for (w, h) in [(10, 3), (40, 8), (120, 20)] {
                let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
                render_visualizer(&state, buf.area, &mut buf);
            }
        }
    }

    #[test]
    fn handles_zero_and_tiny_areas_and_empty_frame() {
        let state = VisualizerState::new(VisualizerMode::SpectrumBars, ColorPalette::Nord);
        for mode in ALL_VISUALIZER_MODES {
            let mut st = state.clone();
            st.mode = mode;
            for (w, h) in [(0, 0), (1, 1), (4, 1)] {
                let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
                render_visualizer(&st, buf.area, &mut buf);
            }
        }
    }

    #[test]
    fn spectrogram_uses_half_blocks_and_caps_history_ring_buffer() {
        let mut state = VisualizerState::new(VisualizerMode::Spectrogram, ColorPalette::CyberNeon);
        for i in 0..(SPECTROGRAM_HISTORY_CAP + 25) {
            state.push_frame(VisualizerFrame {
                bars: vec![(i % 255) as u8; 48],
                peaks: vec![200; 48],
                waveform: vec![0; 64],
            });
        }
        assert_eq!(state.history.len(), SPECTROGRAM_HISTORY_CAP);

        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 6));
        render_visualizer(&state, buf.area, &mut buf);
        assert!(buf.content().iter().any(|c| c.symbol() == "▀"));
    }

    #[test]
    fn waveform_renders_braille_characters() {
        let mut state = VisualizerState::new(VisualizerMode::Waveform, ColorPalette::Gruvbox);
        state.push_frame(VisualizerFrame {
            bars: vec![0; 48],
            peaks: vec![0; 48],
            waveform: vec![90, -90].into_iter().cycle().take(64).collect(),
        });
        let mut buf = Buffer::empty(Rect::new(0, 0, 24, 6));
        render_visualizer(&state, buf.area, &mut buf);
        assert!(buf.content().iter().any(|c| {
            c.symbol()
                .chars()
                .any(|ch| ('\u{2800}'..='\u{28FF}').contains(&ch))
        }));
    }

    #[test]
    fn all_six_theme_presets_produce_distinct_accent_colors() {
        let accents: Vec<Color> = ALL_THEMES.iter().map(|&t| theme_colors(t).accent).collect();
        for i in 0..accents.len() {
            for j in (i + 1)..accents.len() {
                assert_ne!(
                    accents[i], accents[j],
                    "themes {:?} and {:?} share accent color",
                    ALL_THEMES[i], ALL_THEMES[j]
                );
            }
        }
    }

    #[test]
    fn all_themes_provide_three_level_typography_and_apple_rose_matches_spec() {
        for preset in ALL_THEMES {
            let c = theme_colors(preset);
            assert_ne!(c.text, c.text_secondary, "{preset:?} text == text_secondary");
            assert_ne!(
                c.text_secondary, c.text_muted,
                "{preset:?} text_secondary == text_muted"
            );
            assert_ne!(c.text, c.text_muted, "{preset:?} text == text_muted");
        }
        let apple = theme_colors(ColorPalette::AppleRose);
        assert_eq!(apple.bg, Color::Rgb(20, 20, 24));
        assert_eq!(apple.surface, Color::Rgb(30, 30, 36));
        assert_eq!(apple.accent, Color::Rgb(250, 36, 60));
        assert_ne!(
            apple.bar_color_2d(0.0, 0.5),
            apple.bar_color_2d(1.0, 0.5),
            "2D bar color should vary across frequency axis"
        );
    }

    #[test]
    fn anti_staircase_resampling_produces_distinct_smooth_bar_heights() {
        // Only 4 coarse input bands linearly ramping up, upsampled across 12 bars.
        let coarse = vec![20u8, 80, 140, 220];
        let mut state = VisualizerState::new(VisualizerMode::SpectrumBars, ColorPalette::AppleRose);
        state.push_frame(VisualizerFrame {
            bars: coarse.clone(),
            peaks: coarse.clone(),
            waveform: vec![0; 32],
        });

        let bar_count = 12;
        let heights: Vec<f32> = (0..bar_count)
            .map(|b| state.sample_normalized(&state.latest.bars, b as f32 / (bar_count - 1) as f32))
            .collect();

        // Strictly increasing without flat multi-bar staircase plateaus.
        for pair in heights.windows(2) {
            assert!(
                pair[1] > pair[0],
                "expected smooth monotonic rise without plateaus, got {heights:?}"
            );
        }
    }

    #[test]
    fn agc_normalizes_quiet_signals_and_freq_tilt_boosts_high_frequencies() {
        let mut state = VisualizerState::new(VisualizerMode::SpectrumBars, ColorPalette::AppleRose);
        // Feed several quiet frames so AGC decays smoothly down toward floor.
        for _ in 0..40 {
            state.push_frame(VisualizerFrame {
                bars: vec![30; 32],
                peaks: vec![40; 32],
                waveform: vec![0; 32],
            });
        }
        assert!(state.agc_peak >= AGC_FLOOR);

        let low = state.sample_normalized(&state.latest.bars, 0.0);
        let high = state.sample_normalized(&state.latest.bars, 1.0);
        assert!(
            high > low,
            "high-frequency tilt should boost treble ({high}) above flat bass ({low})"
        );
        assert!(
            low > 0.35,
            "AGC should keep quiet signals lively instead of tiny (got {low})"
        );
    }

    #[test]
    fn spectrum_bars_uses_clean_peak_caps_and_fixed_geometry() {
        assert_eq!(bar_geometry(60), (2, 1, 20));
        assert_eq!(bar_geometry(24), (1, 1, 12));
        assert_eq!(bar_geometry(10), (1, 0, 10));

        let mut state = VisualizerState::new(VisualizerMode::SpectrumBars, ColorPalette::AppleRose);
        state.push_frame(VisualizerFrame {
            bars: vec![60; 32],
            peaks: vec![200; 32],
            waveform: vec![0; 32],
        });
        let mut buf = Buffer::empty(Rect::new(0, 0, 48, 8));
        render_visualizer(&state, buf.area, &mut buf);
        assert!(buf.content().iter().any(|c| c.symbol() == "▔"));
        assert!(!buf.content().iter().any(|c| c.symbol() == "·"));
    }
}

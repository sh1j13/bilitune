use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::DynamicImage;
use image::imageops::FilterType;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::visualizer::ThemeColors;

const CACHE_CAPACITY: usize = 8;
const COVER_MAX_DIM: u32 = 400;
const HUE_BUCKETS: usize = 12;

#[derive(Clone, Debug)]
pub struct CachedCoverArt {
    pub image: Arc<DynamicImage>,
    pub dominant_color: Option<Color>,
}

/// Small bounded cache of decoded cover images and their extracted dominant accent colors.
/// Negative-caches missing or corrupt paths so rendering never re-opens failing files per frame.
#[derive(Debug, Default)]
pub struct CoverArtCache {
    entries: VecDeque<(PathBuf, Option<CachedCoverArt>)>,
}

impl CoverArtCache {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(CACHE_CAPACITY),
        }
    }

    /// Return the cached cover art for `path`, decoding and downscaling once on cache miss.
    /// Returns `None` gracefully (and negative-caches the miss) if the file is missing, unreadable,
    /// or corrupt.
    pub fn get_or_load(&mut self, path: &Path) -> Option<&CachedCoverArt> {
        if let Some(pos) = self.entries.iter().position(|(p, _)| p == path) {
            if pos + 1 != self.entries.len() {
                if let Some(item) = self.entries.remove(pos) {
                    self.entries.push_back(item);
                }
            }
            return self.entries.back().and_then(|(_, v)| v.as_ref());
        }

        let entry = image::open(path).ok().map(|raw| {
            let thumb = raw.thumbnail(COVER_MAX_DIM, COVER_MAX_DIM);
            let dominant_color = extract_dominant_color(&thumb);
            CachedCoverArt {
                image: Arc::new(thumb),
                dominant_color,
            }
        });

        if self.entries.len() >= CACHE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((path.to_path_buf(), entry));
        self.entries.back().and_then(|(_, v)| v.as_ref())
    }

    #[allow(dead_code)]
    pub fn get_dominant_color(&mut self, path: &Path) -> Option<Color> {
        self.get_or_load(path).and_then(|c| c.dominant_color)
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Extract a vibrant, dark-background-legible dominant accent color from an image.
pub fn extract_dominant_color(img: &DynamicImage) -> Option<Color> {
    let thumb = img.resize_exact(24, 24, FilterType::Triangle).to_rgb8();

    let mut bucket_weights = [0.0_f32; HUE_BUCKETS];
    let mut bucket_r = [0.0_f32; HUE_BUCKETS];
    let mut bucket_g = [0.0_f32; HUE_BUCKETS];
    let mut bucket_b = [0.0_f32; HUE_BUCKETS];

    for px in thumb.pixels() {
        let [r, g, b] = px.0;
        let (h, s, v) = rgb_to_hsv(r, g, b);
        // Skip near-black, near-white, or gray/desaturated pixels.
        if v < 0.18 || s < 0.22 || (v > 0.96 && s < 0.28) {
            continue;
        }
        let weight = s * s * (0.4 + 0.6 * v);
        let bucket = ((h / 360.0) * HUE_BUCKETS as f32).floor() as usize % HUE_BUCKETS;
        bucket_weights[bucket] += weight;
        bucket_r[bucket] += r as f32 * weight;
        bucket_g[bucket] += g as f32 * weight;
        bucket_b[bucket] += b as f32 * weight;
    }

    let (best_idx, &best_weight) = bucket_weights
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))?;

    if best_weight <= 0.0 {
        return None;
    }

    let avg_r = (bucket_r[best_idx] / best_weight).round().clamp(0.0, 255.0) as u8;
    let avg_g = (bucket_g[best_idx] / best_weight).round().clamp(0.0, 255.0) as u8;
    let avg_b = (bucket_b[best_idx] / best_weight).round().clamp(0.0, 255.0) as u8;

    let (h, s, v) = rgb_to_hsv(avg_r, avg_g, avg_b);
    let clamped_s = s.clamp(0.45, 0.92);
    let clamped_v = v.clamp(0.62, 0.96);
    let (r, g, b) = hsv_to_rgb(h, clamped_s, clamped_v);
    Some(Color::Rgb(r, g, b))
}

/// Render an image into `area` using TrueColor Unicode upper half-blocks (`▀`),
/// center-cropping to match `area`'s visual aspect ratio so covers never stretch.
pub fn render_cover_halfblock(img: &DynamicImage, area: Rect, buf: &mut Buffer) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let px_w = area.width as u32;
    let px_h = (area.height as u32) * 2;
    let cropped = center_crop_to_aspect(img, px_w, px_h);
    let resized = cropped
        .resize_exact(px_w, px_h, FilterType::Triangle)
        .to_rgb8();

    for cy in 0..area.height {
        let top_y = (cy as u32) * 2;
        let bot_y = top_y + 1;
        for cx in 0..area.width {
            let top = resized.get_pixel(cx as u32, top_y).0;
            let bot = resized.get_pixel(cx as u32, bot_y).0;
            buf[(area.x + cx, area.y + cy)]
                .set_char('▀')
                .set_fg(Color::Rgb(top[0], top[1], top[2]))
                .set_bg(Color::Rgb(bot[0], bot[1], bot[2]));
        }
    }
}

fn center_crop_to_aspect(img: &DynamicImage, target_w: u32, target_h: u32) -> DynamicImage {
    let iw = img.width().max(1);
    let ih = img.height().max(1);
    let target_aspect = target_w.max(1) as f32 / target_h.max(1) as f32;
    let img_aspect = iw as f32 / ih as f32;
    if (img_aspect - target_aspect).abs() < 0.01 {
        return img.clone();
    }
    let (cw, ch) = if img_aspect > target_aspect {
        let cw = ((ih as f32 * target_aspect).round() as u32).clamp(1, iw);
        (cw, ih)
    } else {
        let ch = ((iw as f32 / target_aspect).round() as u32).clamp(1, ih);
        (iw, ch)
    };
    let cx = iw.saturating_sub(cw) / 2;
    let cy = ih.saturating_sub(ch) / 2;
    img.crop_imm(cx, cy, cw, ch)
}

/// Center-crop `img` to match `(out_w, out_h)` exact aspect ratio (zero stretching),
/// resize with Lanczos3, and apply smooth anti-aliased rounded corners blended into `bg_rgb`.
pub fn render_cover_rounded_rect_rgb24(
    img: &DynamicImage,
    out_w: u32,
    out_h: u32,
    corner_radius: f32,
    bg_rgb: [u8; 3],
) -> Vec<u8> {
    let out_w = out_w.max(16);
    let out_h = out_h.max(16);
    let cropped = center_crop_to_aspect(img, out_w, out_h);
    let resized = cropped
        .resize_exact(out_w, out_h, FilterType::Lanczos3)
        .to_rgb8();

    let half_w = out_w as f32 * 0.5;
    let half_h = out_h as f32 * 0.5;
    let r = corner_radius.clamp(0.0, half_w.min(half_h) * 0.45);
    let mut out = resized.into_raw();

    if r <= 0.5 {
        return out;
    }

    for y in 0..out_h {
        let py = y as f32 + 0.5;
        let qy = (py - half_h).abs() - (half_h - r);
        if qy <= -1.0 {
            continue;
        }
        for x in 0..out_w {
            let px = x as f32 + 0.5;
            let qx = (px - half_w).abs() - (half_w - r);
            if qx <= -1.0 {
                continue;
            }
            let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                + qx.max(qy).min(0.0)
                - r;
            if dist > -0.75 {
                let alpha = (0.5 - dist / 1.5).clamp(0.0, 1.0);
                let idx = ((y * out_w + x) * 3) as usize;
                for ch in 0..3 {
                    let fg = out[idx + ch] as f32;
                    let bg = bg_rgb[ch] as f32;
                    out[idx + ch] = (bg + (fg - bg) * alpha).round() as u8;
                }
            }
        }
    }
    out
}

/// Center-crop `img` to a 1:1 square, resize to `size × size` with Lanczos3, and apply smooth
/// anti-aliased rounded corners blended cleanly into `bg_rgb` for Kitty Graphics display.
#[allow(dead_code)]
pub fn render_cover_rounded_rgb24(
    img: &DynamicImage,
    size: u32,
    corner_radius: f32,
    bg_rgb: [u8; 3],
) -> Vec<u8> {
    render_cover_rounded_rect_rgb24(img, size, size, corner_radius, bg_rgb)
}

pub fn render_cover_placeholder(area: Rect, buf: &mut Buffer, colors: &ThemeColors) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            buf[(x, y)].set_char(' ').set_bg(colors.surface);
        }
    }

    if area.width >= 4 && area.height >= 3 {
        let left = area.x;
        let right = area.x + area.width - 1;
        let top = area.y;
        let bottom = area.y + area.height - 1;

        buf[(left, top)].set_char('╭').set_fg(colors.border);
        buf[(right, top)].set_char('╮').set_fg(colors.border);
        buf[(left, bottom)].set_char('╰').set_fg(colors.border);
        buf[(right, bottom)].set_char('╯').set_fg(colors.border);

        for x in (left + 1)..right {
            buf[(x, top)].set_char('─').set_fg(colors.border);
            buf[(x, bottom)].set_char('─').set_fg(colors.border);
        }
        for y in (top + 1)..bottom {
            buf[(left, y)].set_char('│').set_fg(colors.border);
            buf[(right, y)].set_char('│').set_fg(colors.border);
        }
    }

    let cx = area.x + area.width / 2;
    let cy = area.y + area.height / 2;
    buf[(cx, cy)]
        .set_char('♪')
        .set_fg(colors.accent)
        .set_bg(colors.surface);
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let h = if delta <= f32::EPSILON {
        0.0
    } else if (max - rf).abs() <= f32::EPSILON {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() <= f32::EPSILON {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    let s = if max <= f32::EPSILON {
        0.0
    } else {
        delta / max
    };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visualizer::{ColorPalette, theme_colors};
    use image::{ImageBuffer, Rgb};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "bilimusic-cover-art-{name}-{}-{nanos}.png",
            std::process::id()
        ))
    }

    fn make_solid_image(w: u32, h: u32, rgb: [u8; 3]) -> DynamicImage {
        let buf = ImageBuffer::from_pixel(w, h, Rgb(rgb));
        DynamicImage::ImageRgb8(buf)
    }

    #[test]
    fn extract_dominant_color_picks_vibrant_color_and_skips_grayscale() {
        let gray = make_solid_image(16, 16, [120, 120, 120]);
        assert_eq!(extract_dominant_color(&gray), None);

        let dark = make_solid_image(16, 16, [10, 10, 10]);
        assert_eq!(extract_dominant_color(&dark), None);

        // Image with mostly dark background and a vibrant crimson patch.
        let mut buf = ImageBuffer::from_pixel(24, 24, Rgb([15u8, 15, 18]));
        for y in 6..18 {
            for x in 6..18 {
                buf.put_pixel(x, y, Rgb([230, 40, 70]));
            }
        }
        let img = DynamicImage::ImageRgb8(buf);
        let color = extract_dominant_color(&img).expect("should extract vibrant color");
        match color {
            Color::Rgb(r, g, b) => {
                assert!(r > g + 60 && r > b + 40, "expected reddish dominant color, got ({r}, {g}, {b})");
                assert!(r >= 150, "dominant color should be bright enough for dark bg");
            }
            other => panic!("expected Color::Rgb, got {other:?}"),
        }
    }

    #[test]
    fn render_cover_halfblock_encodes_top_fg_and_bottom_bg() {
        let mut buf_img = ImageBuffer::new(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                let px = if y < 2 {
                    Rgb([250u8, 20, 40])
                } else {
                    Rgb([20u8, 120, 240])
                };
                buf_img.put_pixel(x, y, px);
            }
        }
        let img = DynamicImage::ImageRgb8(buf_img);
        let area = Rect::new(0, 0, 4, 2);
        let mut term_buf = Buffer::empty(area);
        render_cover_halfblock(&img, area, &mut term_buf);

        for y in 0..2 {
            for x in 0..4 {
                let cell = &term_buf[(x, y)];
                assert_eq!(cell.symbol(), "▀");
                assert!(matches!(cell.fg, Color::Rgb(_, _, _)));
                assert!(matches!(cell.bg, Color::Rgb(_, _, _)));
            }
        }
        // Top row should be reddish, bottom row should be bluish.
        match term_buf[(0, 0)].fg {
            Color::Rgb(r, _, b) => assert!(r > 200 && b < 80),
            other => panic!("expected rgb fg, got {other:?}"),
        }
        match term_buf[(0, 1)].bg {
            Color::Rgb(r, _, b) => assert!(b > 200 && r < 80),
            other => panic!("expected rgb bg, got {other:?}"),
        }
    }

    #[test]
    fn render_cover_placeholder_draws_card_and_music_note() {
        let colors = theme_colors(ColorPalette::AppleRose);
        let area = Rect::new(0, 0, 8, 5);
        let mut buf = Buffer::empty(area);
        render_cover_placeholder(area, &mut buf, &colors);

        assert_eq!(buf[(0, 0)].symbol(), "╭");
        assert_eq!(buf[(7, 4)].symbol(), "╯");
        assert_eq!(buf[(4, 2)].symbol(), "♪");
    }

    #[test]
    fn cover_art_cache_loads_png_downscales_and_negative_caches_failures() {
        let mut cache = CoverArtCache::new();
        let missing = unique_temp_path("missing");
        assert!(cache.get_or_load(&missing).is_none());
        assert_eq!(cache.len(), 1, "missing path should be negative-cached");

        let corrupt = unique_temp_path("corrupt");
        fs::write(&corrupt, b"not a valid image").unwrap();
        assert!(cache.get_or_load(&corrupt).is_none());
        assert_eq!(cache.len(), 2, "corrupt path should be negative-cached");
        let _ = fs::remove_file(&corrupt);

        // Even if a valid image is later written at a negative-cached path, cache avoids re-reading.
        let img = make_solid_image(256, 256, [40, 180, 240]);
        img.save(&missing).unwrap();
        assert!(cache.get_or_load(&missing).is_none());
        let _ = fs::remove_file(&missing);

        let valid = unique_temp_path("valid");
        img.save(&valid).unwrap();

        let loaded = cache.get_or_load(&valid).expect("should decode valid png");
        assert!(loaded.dominant_color.is_some());
        assert!(loaded.image.width() <= COVER_MAX_DIM && loaded.image.height() <= COVER_MAX_DIM);
        let ptr = Arc::as_ptr(&loaded.image);
        assert_eq!(cache.len(), 3);

        // Second lookup hits cache with the same Arc allocation even if file is deleted.
        let _ = fs::remove_file(&valid);
        let cached = cache.get_or_load(&valid).expect("should hit cache");
        assert!(cached.dominant_color.is_some());
        assert_eq!(Arc::as_ptr(&cached.image), ptr);
    }
}

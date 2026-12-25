use std::io::{self, Write};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use bilimusic_core::models::{AvatarStyle, DeckStyle, PlaybackStatus, ThemePreset};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::app::{App, View};
use crate::cover_art::render_cover_rounded_rect_rgb24;
use crate::pixel_deck::{
    DECK_ASPECT_RATIO, KITTY_OUT_H, KITTY_OUT_W, UiIcon, render_bili_tv_logo_kitty_rgba32,
    render_pixel_avatar_kitty_rgba32, render_pixel_deck_kitty_rgba32, render_ui_icon_kitty_rgba32,
};
use crate::ui::{MIN_HEIGHT, MIN_WIDTH, compute_layout};
use crate::visualizer::theme_colors;

const COVER_IMAGE_ID: u32 = 1;
const DECK_IMAGE_ID: u32 = 2;
const LOGO_IMAGE_ID: u32 = 3;
const NAV_ICON_BASE_ID: u32 = 4; // IDs 4, 5, 6, 7 for Home, Search, Library, Settings
const VOL_ICON_ID: u32 = 8;
const QUEUE_ICON_ID: u32 = 9;
const AVATAR_IMAGE_ID: u32 = 10;
const CHUNK_SIZE: usize = 4096;
const COVER_BASE_H_PX: f32 = 220.0;

/// Detect whether the active terminal supports the Kitty Graphics Protocol
/// (Kitty, Ghostty, WezTerm).
pub fn is_kitty_graphics_supported() -> bool {
    if std::env::var_os("KITTY_WINDOW_ID").is_some() {
        return true;
    }
    if let Ok(term) = std::env::var("TERM") {
        let lower = term.to_ascii_lowercase();
        if lower.contains("kitty") || lower.contains("ghostty") {
            return true;
        }
    }
    if let Ok(prog) = std::env::var("TERM_PROGRAM") {
        let lower = prog.to_ascii_lowercase();
        if lower.contains("kitty") || lower.contains("ghostty") || lower.contains("wezterm") {
            return true;
        }
    }
    false
}

/// Transmit and display an RGB24 image at `area` using Kitty Graphics Protocol (`o=z` zlib).
/// Replaces any existing image with `image_id` in-place (`C=1,q=2`) with zero cursor movement.
pub fn write_kitty_rgb_image(
    out: &mut impl Write,
    image_id: u32,
    area: Rect,
    width: u32,
    height: u32,
    rgb: &[u8],
) -> io::Result<()> {
    write_kitty_image(out, 24, image_id, area, width, height, rgb)
}

/// Transmit and display an RGBA32 image (`f=32`, alpha-blended over terminal background) at `area`.
pub fn write_kitty_rgba_image(
    out: &mut impl Write,
    image_id: u32,
    area: Rect,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> io::Result<()> {
    write_kitty_image(out, 32, image_id, area, width, height, rgba)
}

fn write_kitty_image(
    out: &mut impl Write,
    format_bits: u8,
    image_id: u32,
    area: Rect,
    width: u32,
    height: u32,
    data: &[u8],
) -> io::Result<()> {
    if area.width == 0 || area.height == 0 || width == 0 || height == 0 || data.is_empty() {
        return Ok(());
    }

    let mut encoder = ZlibEncoder::new(Vec::with_capacity(data.len() / 4), Compression::fast());
    encoder.write_all(data)?;
    let compressed = encoder.finish()?;
    let b64 = BASE64_STD.encode(&compressed);

    // Move cursor to 1-based top-left cell of target placement area.
    write!(out, "\x1b[{};{}H", area.y + 1, area.x + 1)?;

    let bytes = b64.as_bytes();
    let total = bytes.len();
    let mut offset = 0usize;
    let mut first = true;
    while offset < total {
        let end = (offset + CHUNK_SIZE).min(total);
        let more = if end < total { 1 } else { 0 };
        let chunk = std::str::from_utf8(&bytes[offset..end]).unwrap_or("");
        if first {
            write!(
                out,
                "\x1b_Ga=T,f={format_bits},o=z,s={width},v={height},c={},r={},i={image_id},C=1,q=2,m={more};{chunk}\x1b\\",
                area.width, area.height
            )?;
            first = false;
        } else {
            write!(out, "\x1b_Gm={more};{chunk}\x1b\\")?;
        }
        offset = end;
    }
    Ok(())
}

pub fn delete_kitty_image(out: &mut impl Write, image_id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=I,i={image_id},q=2\x1b\\")
}

pub fn clear_all_kitty_images(out: &mut impl Write) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=a,q=2\x1b\\")
}

/// Query the terminal's actual physical cell aspect ratio (`cell_width_px / cell_height_px`)
/// via `TIOCGWINSZ` so Kitty placements never stretch or squish album covers or circles.
pub fn detect_cell_aspect() -> f32 {
    if let Ok(ws) = crossterm::terminal::window_size() {
        if ws.columns > 0 && ws.rows > 0 && ws.width > 0 && ws.height > 0 {
            let cw = ws.width as f32 / ws.columns as f32;
            let ch = ws.height as f32 / ws.rows as f32;
            let ratio = cw / ch;
            if (0.25..=1.2).contains(&ratio) {
                return ratio;
            }
        }
    }
    0.48
}

/// Compute a centered sub-rect inside `area` preserving visual aspect ratio `aspect_w_over_h`
/// using the exact physical cell ratio `cell_w_over_h`.
pub fn fit_centered_rect_with_cell_aspect(
    area: Rect,
    aspect_w_over_h: f32,
    cell_w_over_h: f32,
) -> Rect {
    if area.width < 4 || area.height < 2 {
        return area;
    }
    let cell_ratio = cell_w_over_h.clamp(0.25, 1.2);
    let max_vis_w = area.width as f32 * cell_ratio;
    let max_vis_h = area.height as f32;

    let (vis_w, vis_h) = if max_vis_w / max_vis_h > aspect_w_over_h {
        (max_vis_h * aspect_w_over_h, max_vis_h)
    } else {
        (max_vis_w, max_vis_w / aspect_w_over_h)
    };

    let cols = (vis_w / cell_ratio).round().clamp(4.0, area.width as f32) as u16;
    let rows = vis_h.round().clamp(2.0, area.height as f32) as u16;
    let x = area.x + area.width.saturating_sub(cols) / 2;
    let y = area.y + area.height.saturating_sub(rows) / 2;
    Rect::new(x, y, cols, rows)
}

/// Compute a centered sub-rect inside `area` preserving visual aspect ratio `aspect_w_over_h`
/// (assuming standard 1:2 monospace cell aspect ratio, where 2 columns ≈ 1 row visually).
pub fn fit_centered_rect(area: Rect, aspect_w_over_h: f32) -> Rect {
    fit_centered_rect_with_cell_aspect(area, aspect_w_over_h, 0.5)
}

fn color_to_rgb_bytes(color: Color) -> [u8; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Black => [16, 18, 24],
        Color::DarkGray => [108, 112, 134],
        Color::Gray => [186, 194, 222],
        Color::White => [242, 246, 255],
        Color::Red | Color::LightRed => [243, 139, 168],
        Color::Green | Color::LightGreen => [166, 227, 161],
        Color::Yellow | Color::LightYellow => [249, 226, 175],
        Color::Blue | Color::LightBlue => [137, 180, 250],
        Color::Magenta | Color::LightMagenta => [245, 194, 231],
        Color::Cyan | Color::LightCyan => [137, 220, 235],
        _ => [205, 214, 244],
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CoverCacheKey {
    path: String,
    rect: Rect,
    out_w: u32,
    out_h: u32,
    theme: ThemePreset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DeckCacheKey {
    style: DeckStyle,
    step: u32,
    playing: bool,
    rect: Rect,
    theme: ThemePreset,
}

/// Pad a square (or rectangular) RGBA32 icon into a transparent canvas whose aspect ratio matches
/// the target terminal cell slot (`slot_aspect = (cols * cell_aspect) / rows`), so Kitty never
/// stretches or squishes icons regardless of font size or `cell_height`.
fn pad_rgba_to_slot_aspect(
    src_w: u32,
    src_h: u32,
    src: &[u8],
    slot_aspect: f32,
    fill_ratio: f32,
) -> (u32, u32, Vec<u8>) {
    let slot_aspect = slot_aspect.clamp(0.35, 2.5);
    let fill_ratio = fill_ratio.clamp(0.5, 1.0);
    let base_w = (src_w as f32 / fill_ratio).round().max(src_w as f32);
    let base_h = (src_h as f32 / fill_ratio).round().max(src_h as f32);
    let base_aspect = base_w / base_h;

    let (out_w, out_h) = if slot_aspect < base_aspect {
        // Slot is taller than icon -> add transparent vertical padding.
        let w = base_w.round() as u32;
        let h = (base_w / slot_aspect).round().max(base_h) as u32;
        (w, h)
    } else {
        // Slot is wider than icon -> add transparent horizontal padding.
        let h = base_h.round() as u32;
        let w = (base_h * slot_aspect).round().max(base_w) as u32;
        (w, h)
    };

    let ox = (out_w.saturating_sub(src_w)) / 2;
    let oy = (out_h.saturating_sub(src_h)) / 2;
    let mut dst = vec![0u8; (out_w * out_h * 4) as usize];
    for y in 0..src_h {
        let src_off = (y * src_w * 4) as usize;
        let dst_off = (((oy + y) * out_w + ox) * 4) as usize;
        let row_bytes = (src_w * 4) as usize;
        dst[dst_off..dst_off + row_bytes].copy_from_slice(&src[src_off..src_off + row_bytes]);
    }
    (out_w, out_h, dst)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct IconCacheKey {
    rect: Rect,
    icon: UiIcon,
    fg: [u8; 3],
    aspect_milli: u16,
}

fn view_to_ui_icon(v: View) -> Option<UiIcon> {
    match v {
        View::Discover => Some(UiIcon::Home),
        View::Search => Some(UiIcon::Search),
        View::Library => Some(UiIcon::Library),
        View::Settings => Some(UiIcon::Settings),
        _ => None,
    }
}

/// Manages Kitty Graphics Protocol overlays:
/// 1. Left-panel rounded mini album cover (`COVER_IMAGE_ID = 1`)
/// 2. Center-panel 16-bit animated game pixel deck (`DECK_IMAGE_ID = 2`)
/// 3. Top-bar pixel-art BiliTv mini-logo (`LOGO_IMAGE_ID = 3`)
/// 4. Font-independent UI icons: 4 top-bar nav icons (`4..=7`), volume (`8`), queue (`9`)
#[derive(Debug)]
pub struct KittyOverlayManager {
    enabled: bool,
    cover_visible: bool,
    deck_visible: bool,
    logo_visible: bool,
    nav_icons_visible: [bool; 4],
    vol_icon_visible: bool,
    queue_icon_visible: bool,
    avatar_visible: bool,
    last_cover: Option<CoverCacheKey>,
    last_deck: Option<DeckCacheKey>,
    last_logo: Option<(Rect, ThemePreset, u16)>,
    last_nav_icons: [Option<IconCacheKey>; 4],
    last_vol_icon: Option<IconCacheKey>,
    last_queue_icon: Option<IconCacheKey>,
    last_avatar: Option<(Rect, AvatarStyle, ThemePreset, u16)>,
}

impl KittyOverlayManager {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            cover_visible: false,
            deck_visible: false,
            logo_visible: false,
            nav_icons_visible: [false; 4],
            vol_icon_visible: false,
            queue_icon_visible: false,
            avatar_visible: false,
            last_cover: None,
            last_deck: None,
            last_logo: None,
            last_nav_icons: [None, None, None, None],
            last_vol_icon: None,
            last_queue_icon: None,
            last_avatar: None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let any_visible = self.cover_visible
            || self.deck_visible
            || self.logo_visible
            || self.nav_icons_visible.iter().any(|&v| v)
            || self.vol_icon_visible
            || self.queue_icon_visible
            || self.avatar_visible;
        if any_visible {
            clear_all_kitty_images(out)?;
            out.flush()?;
            self.cover_visible = false;
            self.deck_visible = false;
            self.logo_visible = false;
            self.nav_icons_visible = [false; 4];
            self.vol_icon_visible = false;
            self.queue_icon_visible = false;
            self.avatar_visible = false;
            self.last_cover = None;
            self.last_deck = None;
            self.last_logo = None;
            self.last_nav_icons = [None, None, None, None];
            self.last_vol_icon = None;
            self.last_queue_icon = None;
            self.last_avatar = None;
        }
        Ok(())
    }

    /// Synchronize Kitty graphics overlays after `terminal.draw(...)`.
    pub fn sync(
        &mut self,
        out: &mut impl Write,
        app: &mut App,
        terminal_area: Rect,
    ) -> io::Result<()> {
        if !self.enabled {
            return Ok(());
        }

        if app.fullscreen_visualizer
            || app.lyrics_view_open
            || terminal_area.width < MIN_WIDTH
            || terminal_area.height < MIN_HEIGHT
        {
            return self.clear(out);
        }

        let regions = compute_layout(terminal_area, app);
        let theme = app.active_palette();
        let colors = theme_colors(theme);
        let cell_aspect = detect_cell_aspect();
        let aspect_milli = (cell_aspect * 1000.0).round() as u16;
        let mut flushed = false;

        // 0. Top-bar pixel-art BiliTv mini-logo (Image ID 3) — visible on all main views
        if let Some(logo_rect) = regions.brand_logo {
            let key = (logo_rect, theme, aspect_milli);
            if self.last_logo != Some(key) {
                let (lw, lh, raw) = render_bili_tv_logo_kitty_rgba32(theme);
                let slot_aspect =
                    (logo_rect.width as f32 * cell_aspect) / (logo_rect.height.max(1) as f32);
                let (pw, ph, padded) = pad_rgba_to_slot_aspect(lw, lh, &raw, slot_aspect, 0.94);
                write_kitty_rgba_image(out, LOGO_IMAGE_ID, logo_rect, pw, ph, &padded)?;
                self.logo_visible = true;
                self.last_logo = Some(key);
                flushed = true;
            }
        } else if self.logo_visible {
            delete_kitty_image(out, LOGO_IMAGE_ID)?;
            self.logo_visible = false;
            self.last_logo = None;
            flushed = true;
        }

        // 0b. Top-bar font-independent nav icons (Image IDs 4..=7)
        for slot_idx in 0..4 {
            let img_id = NAV_ICON_BASE_ID + slot_idx as u32;
            if let Some(&(rect, view)) = regions.nav_icon_slots.get(slot_idx) {
                if let Some(icon) = view_to_ui_icon(view) {
                    let fg = color_to_rgb_bytes(if app.view == view {
                        colors.active_fg
                    } else {
                        colors.text_secondary
                    });
                    let key = IconCacheKey {
                        rect,
                        icon,
                        fg,
                        aspect_milli,
                    };
                    if self.last_nav_icons[slot_idx].as_ref() != Some(&key) {
                        let (iw, ih, raw) = render_ui_icon_kitty_rgba32(icon, fg);
                        let slot_aspect =
                            (rect.width as f32 * cell_aspect) / (rect.height.max(1) as f32);
                        let (pw, ph, padded) =
                            pad_rgba_to_slot_aspect(iw, ih, &raw, slot_aspect, 0.84);
                        write_kitty_rgba_image(out, img_id, rect, pw, ph, &padded)?;
                        self.nav_icons_visible[slot_idx] = true;
                        self.last_nav_icons[slot_idx] = Some(key);
                        flushed = true;
                    }
                    continue;
                }
            }
            if self.nav_icons_visible[slot_idx] {
                delete_kitty_image(out, img_id)?;
                self.nav_icons_visible[slot_idx] = false;
                self.last_nav_icons[slot_idx] = None;
                flushed = true;
            }
        }

        // 0c. Font-independent volume & queue icons (Image IDs 8 & 9)
        if let Some(vol_rect) = regions.vol_icon_slot {
            let icon = if app.is_muted() {
                UiIcon::VolumeMute
            } else if app.playback.volume < 0.45 {
                UiIcon::VolumeLow
            } else {
                UiIcon::VolumeHigh
            };
            let fg = color_to_rgb_bytes(if app.is_muted() {
                colors.warning
            } else {
                colors.accent
            });
            let key = IconCacheKey {
                rect: vol_rect,
                icon,
                fg,
                aspect_milli,
            };
            if self.last_vol_icon.as_ref() != Some(&key) {
                let (iw, ih, raw) = render_ui_icon_kitty_rgba32(icon, fg);
                let slot_aspect =
                    (vol_rect.width as f32 * cell_aspect) / (vol_rect.height.max(1) as f32);
                let (pw, ph, padded) = pad_rgba_to_slot_aspect(iw, ih, &raw, slot_aspect, 0.84);
                write_kitty_rgba_image(out, VOL_ICON_ID, vol_rect, pw, ph, &padded)?;
                self.vol_icon_visible = true;
                self.last_vol_icon = Some(key);
                flushed = true;
            }
        } else if self.vol_icon_visible {
            delete_kitty_image(out, VOL_ICON_ID)?;
            self.vol_icon_visible = false;
            self.last_vol_icon = None;
            flushed = true;
        }

        if let Some(q_rect) = regions.queue_icon_slot {
            let fg = color_to_rgb_bytes(if app.queue_modal_open {
                colors.active_fg
            } else {
                colors.text_secondary
            });
            let key = IconCacheKey {
                rect: q_rect,
                icon: UiIcon::QueueList,
                fg,
                aspect_milli,
            };
            if self.last_queue_icon.as_ref() != Some(&key) {
                let (iw, ih, raw) = render_ui_icon_kitty_rgba32(UiIcon::QueueList, fg);
                let slot_aspect =
                    (q_rect.width as f32 * cell_aspect) / (q_rect.height.max(1) as f32);
                let (pw, ph, padded) = pad_rgba_to_slot_aspect(iw, ih, &raw, slot_aspect, 0.84);
                write_kitty_rgba_image(out, QUEUE_ICON_ID, q_rect, pw, ph, &padded)?;
                self.queue_icon_visible = true;
                self.last_queue_icon = Some(key);
                flushed = true;
            }
        } else if self.queue_icon_visible {
            delete_kitty_image(out, QUEUE_ICON_ID)?;
            self.queue_icon_visible = false;
            self.last_queue_icon = None;
            flushed = true;
        }

        let modal_open = app.help_open
            || app.queue_modal_open
            || app.qr_modal.is_some()
            || app.sms_modal.is_some()
            || app.new_playlist_modal.is_some()
            || app.rename_playlist_modal.is_some()
            || app.add_to_playlist_modal.is_some();

        // 0d. Personal Center pixel avatar (Image ID 10)
        if !modal_open && app.view == View::Account {
            if let Some(av_rect) = regions.account_avatar {
                let avatar_style = app.config.avatar_style;
                let key = (av_rect, avatar_style, theme, aspect_milli);
                if self.last_avatar != Some(key) {
                    let (aw, ah, raw) = render_pixel_avatar_kitty_rgba32(avatar_style, theme);
                    let slot_aspect =
                        (av_rect.width as f32 * cell_aspect) / (av_rect.height.max(1) as f32);
                    let (pw, ph, padded) = pad_rgba_to_slot_aspect(aw, ah, &raw, slot_aspect, 0.88);
                    write_kitty_rgba_image(out, AVATAR_IMAGE_ID, av_rect, pw, ph, &padded)?;
                    self.avatar_visible = true;
                    self.last_avatar = Some(key);
                    flushed = true;
                }
            }
        } else if self.avatar_visible {
            delete_kitty_image(out, AVATAR_IMAGE_ID)?;
            self.avatar_visible = false;
            self.last_avatar = None;
            flushed = true;
        }

        let obstructed = modal_open || !matches!(app.view, View::Discover | View::Settings);

        if obstructed {
            if self.cover_visible {
                delete_kitty_image(out, COVER_IMAGE_ID)?;
                self.cover_visible = false;
                self.last_cover = None;
                flushed = true;
            }
            if self.deck_visible {
                delete_kitty_image(out, DECK_IMAGE_ID)?;
                self.deck_visible = false;
                self.last_deck = None;
                flushed = true;
            }
            if flushed {
                out.flush()?;
            }
            return Ok(());
        }

        // 1. Left-panel rounded album cover (Image ID 1) — center-cropped to exact physical cell aspect
        if let (Some(cover_rect), Some(path)) = (regions.home_cover, app.cover_path.clone()) {
            let phys_aspect = (cover_rect.width as f32 * cell_aspect)
                / (cover_rect.height.max(1) as f32);
            let out_h = COVER_BASE_H_PX as u32;
            let out_w = (COVER_BASE_H_PX * phys_aspect)
                .round()
                .clamp(64.0, 480.0) as u32;
            let key = CoverCacheKey {
                path: path.clone(),
                rect: cover_rect,
                out_w,
                out_h,
                theme,
            };
            if self.last_cover.as_ref() != Some(&key) {
                if let Some(cached) = app.cover_art.get_or_load(Path::new(&path)).cloned() {
                    let colors = theme_colors(theme);
                    let bg_rgb = color_to_rgb_bytes(colors.surface);
                    let rgb = render_cover_rounded_rect_rgb24(
                        cached.image.as_ref(),
                        out_w,
                        out_h,
                        18.0,
                        bg_rgb,
                    );
                    write_kitty_rgb_image(
                        out,
                        COVER_IMAGE_ID,
                        cover_rect,
                        out_w,
                        out_h,
                        &rgb,
                    )?;
                    self.cover_visible = true;
                    self.last_cover = Some(key);
                    flushed = true;
                } else if self.cover_visible {
                    delete_kitty_image(out, COVER_IMAGE_ID)?;
                    self.cover_visible = false;
                    self.last_cover = None;
                    flushed = true;
                }
            }
        } else if self.cover_visible {
            delete_kitty_image(out, COVER_IMAGE_ID)?;
            self.cover_visible = false;
            self.last_cover = None;
            flushed = true;
        }

        // 2. 16-bit game pixel deck: Home center stage OR Settings live preview (Image ID 2)
        let deck_slot = if app.view == View::Settings {
            regions.settings_deck_preview
        } else {
            regions.home_deck
        };
        if let Some(deck_slot) = deck_slot {
            if deck_slot.width >= 8 && deck_slot.height >= 4 {
                let fit =
                    fit_centered_rect_with_cell_aspect(deck_slot, DECK_ASPECT_RATIO, cell_aspect);
                let playing = if app.view == View::Settings {
                    true
                } else {
                    app.playback.status == PlaybackStatus::Playing
                };
                let key = DeckCacheKey {
                    style: app.deck_style,
                    step: app.deck_step,
                    playing,
                    rect: fit,
                    theme,
                };
                if self.last_deck.as_ref() != Some(&key) {
                    let rgba = render_pixel_deck_kitty_rgba32(
                        app.deck_style,
                        theme,
                        app.deck_step,
                        playing,
                    );
                    write_kitty_rgba_image(
                        out,
                        DECK_IMAGE_ID,
                        fit,
                        KITTY_OUT_W,
                        KITTY_OUT_H,
                        &rgba,
                    )?;
                    self.deck_visible = true;
                    self.last_deck = Some(key);
                    flushed = true;
                }
            } else if self.deck_visible {
                delete_kitty_image(out, DECK_IMAGE_ID)?;
                self.deck_visible = false;
                self.last_deck = None;
                flushed = true;
            }
        } else if self.deck_visible {
            delete_kitty_image(out, DECK_IMAGE_ID)?;
            self.deck_visible = false;
            self.last_deck = None;
            flushed = true;
        }

        if flushed {
            out.flush()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_kitty_rgb_image_emits_valid_zlib_apc_sequence() {
        let rgb = vec![128u8; 16 * 16 * 3];
        let mut out = Vec::new();
        write_kitty_rgb_image(&mut out, 2, Rect::new(5, 3, 20, 10), 16, 16, &rgb).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("\x1b[4;6H"));
        assert!(text.contains("\x1b_Ga=T,f=24,o=z,s=16,v=16,c=20,r=10,i=2,C=1,q=2,m=0;"));
        assert!(text.ends_with("\x1b\\"));
    }

    #[test]
    fn fit_centered_rect_preserves_square_aspect_in_wide_area() {
        let area = Rect::new(10, 5, 60, 15);
        let fit = fit_centered_rect(area, 1.0);
        assert_eq!(fit.height, 15);
        assert_eq!(fit.width, 30);
        assert_eq!(fit.x, 10 + 15);
        assert_eq!(fit.y, 5);
    }
}

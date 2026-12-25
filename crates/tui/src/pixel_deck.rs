use std::f32::consts::{PI, TAU};

use bilimusic_core::models::{AvatarStyle, DeckStyle, ThemePreset};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// Logical 16-bit handheld/arcade 4:3 canvas dimensions (`192 × 144`).
pub const LOGICAL_W: usize = 192;
pub const LOGICAL_H: usize = 144;
/// Integer nearest-neighbor upscale factor for razor-sharp pixel edges in Kitty Graphics Protocol.
pub const KITTY_PIXEL_SCALE: usize = 4;
pub const KITTY_OUT_W: u32 = (LOGICAL_W * KITTY_PIXEL_SCALE) as u32;
pub const KITTY_OUT_H: u32 = (LOGICAL_H * KITTY_PIXEL_SCALE) as u32;
pub const DECK_ASPECT_RATIO: f32 = LOGICAL_W as f32 / LOGICAL_H as f32;

type Rgb = [u8; 3];

/// 2x2 Bayer ordered dithering matrix for authentic 16-bit cel/dithered shading.
const BAYER2: [[u8; 2]; 2] = [[0, 2], [3, 1]];

#[derive(Clone, Copy, Debug)]
pub struct PixelPalette {
    /// Matches the TUI panel `colors.surface` so there is zero bounding-box seam.
    pub bg: Rgb,
    /// Crisp 1px dark game outline.
    pub outline: Rgb,
    pub chassis_hi: Rgb,
    pub chassis: Rgb,
    pub chassis_lo: Rgb,
    pub well: Rgb,
    pub vinyl_base: Rgb,
    pub vinyl_mid: Rgb,
    pub vinyl_sheen: Rgb,
    pub vinyl_bright: Rgb,
    pub accent: Rgb,
    pub accent_hi: Rgb,
    pub accent_lo: Rgb,
    pub alt: Rgb,
    pub alt_hi: Rgb,
    pub warm: Rgb,
    pub metal_hi: Rgb,
    pub metal: Rgb,
    pub metal_lo: Rgb,
    pub paper_hi: Rgb,
    pub paper: Rgb,
    pub paper_lo: Rgb,
    pub led_on: Rgb,
    pub led_off: Rgb,
}

impl PixelPalette {
    /// Build a cohesive 16-bit game pixel-art palette whose `bg` matches `theme_colors(preset).surface`
    /// identically so the pixel deck sits directly on the TUI panel with zero rectangular seam.
    pub fn from_theme(preset: ThemePreset) -> Self {
        match preset {
            ThemePreset::CyberNeon => Self {
                bg: [14, 23, 38],
                outline: [6, 9, 16],
                chassis_hi: [56, 76, 110],
                chassis: [33, 46, 70],
                chassis_lo: [20, 29, 46],
                well: [11, 16, 27],
                vinyl_base: [15, 19, 30],
                vinyl_mid: [26, 34, 52],
                vinyl_sheen: [68, 92, 132],
                vinyl_bright: [130, 168, 220],
                accent: [57, 220, 232],
                accent_hi: [146, 248, 255],
                accent_lo: [24, 128, 152],
                alt: [163, 92, 255],
                alt_hi: [212, 160, 255],
                warm: [255, 184, 92],
                metal_hi: [232, 240, 252],
                metal: [164, 180, 204],
                metal_lo: [92, 108, 134],
                paper_hi: [234, 236, 244],
                paper: [204, 212, 226],
                paper_lo: [158, 168, 188],
                led_on: [57, 217, 154],
                led_off: [88, 52, 68],
            },
            ThemePreset::CatppuccinMocha => Self {
                bg: [49, 50, 68],
                outline: [17, 17, 27],
                chassis_hi: [108, 112, 134],
                chassis: [69, 71, 90],
                chassis_lo: [36, 37, 54],
                well: [24, 24, 37],
                vinyl_base: [19, 20, 31],
                vinyl_mid: [35, 37, 54],
                vinyl_sheen: [84, 88, 120],
                vinyl_bright: [156, 162, 204],
                accent: [203, 166, 247],
                accent_hi: [245, 194, 231],
                accent_lo: [126, 92, 178],
                alt: [137, 180, 250],
                alt_hi: [180, 210, 255],
                warm: [249, 226, 175],
                metal_hi: [236, 239, 248],
                metal: [176, 182, 204],
                metal_lo: [108, 112, 134],
                paper_hi: [242, 236, 232],
                paper: [218, 210, 206],
                paper_lo: [176, 168, 166],
                led_on: [166, 227, 161],
                led_off: [98, 68, 82],
            },
            ThemePreset::AppleRose => Self {
                bg: [30, 30, 36],
                outline: [10, 10, 13],
                chassis_hi: [86, 78, 88],
                chassis: [54, 49, 58],
                chassis_lo: [36, 33, 40],
                well: [18, 17, 22],
                vinyl_base: [17, 17, 22],
                vinyl_mid: [31, 30, 39],
                vinyl_sheen: [78, 74, 92],
                vinyl_bright: [162, 152, 176],
                accent: [250, 36, 60],
                accent_hi: [255, 128, 146],
                accent_lo: [158, 20, 42],
                alt: [255, 158, 108],
                alt_hi: [255, 210, 172],
                warm: [255, 206, 116],
                metal_hi: [242, 240, 244],
                metal: [182, 178, 188],
                metal_lo: [110, 106, 118],
                paper_hi: [244, 238, 236],
                paper: [220, 210, 208],
                paper_lo: [178, 166, 164],
                led_on: [126, 217, 157],
                led_off: [104, 48, 58],
            },
            ThemePreset::Gruvbox => Self {
                bg: [60, 56, 54],
                outline: [20, 18, 17],
                chassis_hi: [124, 111, 100],
                chassis: [80, 73, 69],
                chassis_lo: [50, 48, 47],
                well: [29, 32, 33],
                vinyl_base: [24, 22, 21],
                vinyl_mid: [40, 36, 34],
                vinyl_sheen: [92, 82, 74],
                vinyl_bright: [172, 156, 138],
                accent: [254, 128, 25],
                accent_hi: [250, 189, 47],
                accent_lo: [172, 78, 14],
                alt: [142, 192, 124],
                alt_hi: [184, 218, 152],
                warm: [250, 189, 47],
                metal_hi: [242, 232, 212],
                metal: [188, 174, 152],
                metal_lo: [118, 106, 92],
                paper_hi: [246, 236, 210],
                paper: [222, 206, 174],
                paper_lo: [182, 164, 134],
                led_on: [184, 187, 38],
                led_off: [96, 62, 48],
            },
            ThemePreset::Nord => Self {
                bg: [59, 66, 82],
                outline: [24, 28, 36],
                chassis_hi: [108, 122, 148],
                chassis: [76, 86, 106],
                chassis_lo: [46, 52, 64],
                well: [34, 39, 49],
                vinyl_base: [24, 28, 36],
                vinyl_mid: [40, 46, 58],
                vinyl_sheen: [88, 104, 130],
                vinyl_bright: [164, 186, 214],
                accent: [136, 192, 208],
                accent_hi: [190, 228, 238],
                accent_lo: [94, 129, 172],
                alt: [129, 161, 193],
                alt_hi: [180, 142, 173],
                warm: [235, 203, 139],
                metal_hi: [236, 239, 244],
                metal: [184, 194, 210],
                metal_lo: [114, 126, 148],
                paper_hi: [238, 241, 246],
                paper: [216, 222, 233],
                paper_lo: [172, 182, 198],
                led_on: [163, 190, 140],
                led_off: [104, 68, 76],
            },
            ThemePreset::TerminalNative => Self {
                bg: [24, 28, 38],
                outline: [8, 10, 16],
                chassis_hi: [76, 88, 112],
                chassis: [46, 54, 72],
                chassis_lo: [28, 34, 48],
                well: [14, 17, 24],
                vinyl_base: [16, 19, 26],
                vinyl_mid: [29, 35, 48],
                vinyl_sheen: [74, 88, 116],
                vinyl_bright: [148, 170, 206],
                accent: [96, 208, 236],
                accent_hi: [172, 240, 255],
                accent_lo: [42, 122, 152],
                alt: [164, 132, 236],
                alt_hi: [208, 186, 255],
                warm: [244, 196, 108],
                metal_hi: [236, 240, 248],
                metal: [172, 182, 200],
                metal_lo: [100, 112, 132],
                paper_hi: [238, 240, 244],
                paper: [210, 216, 226],
                paper_lo: [166, 174, 188],
                led_on: [96, 220, 156],
                led_off: [88, 54, 66],
            },
        }
    }
}

/// Tiny 3x5 pixel bitmap font for authentic 16-bit hardware labels.
fn font_glyph(ch: char) -> [u8; 5] {
    match ch {
        'A' => [2, 5, 7, 5, 5],
        'B' => [6, 5, 6, 5, 6],
        'C' => [3, 4, 4, 4, 3],
        'D' => [6, 5, 5, 5, 6],
        'E' => [7, 4, 6, 4, 7],
        'F' => [7, 4, 6, 4, 4],
        'G' => [3, 4, 5, 5, 3],
        'H' => [5, 5, 7, 5, 5],
        'I' => [7, 2, 2, 2, 7],
        'K' => [5, 5, 6, 5, 5],
        'L' => [4, 4, 4, 4, 7],
        'M' => [5, 7, 7, 5, 5],
        'N' => [5, 7, 7, 7, 5],
        'O' => [2, 5, 5, 5, 2],
        'P' => [6, 5, 6, 4, 4],
        'R' => [6, 5, 6, 5, 5],
        'S' => [3, 4, 2, 1, 6],
        'T' => [7, 2, 2, 2, 2],
        'U' => [5, 5, 5, 5, 7],
        'V' => [5, 5, 5, 5, 2],
        'Y' => [5, 5, 2, 2, 2],
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [6, 1, 2, 4, 7],
        '3' => [6, 1, 6, 1, 6],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 6, 1, 6],
        '6' => [3, 4, 7, 5, 7],
        '9' => [7, 5, 7, 1, 6],
        '-' => [0, 0, 7, 0, 0],
        '.' => [0, 0, 0, 0, 2],
        _ => [0, 0, 0, 0, 0],
    }
}

pub struct LogicalCanvas {
    /// Row-major `LOGICAL_W * LOGICAL_H` RGB pixels.
    pixels: Vec<Rgb>,
    /// Tracks which pixels were explicitly drawn vs untouched background (for transparent RGBA32).
    drawn: Vec<bool>,
}

impl LogicalCanvas {
    pub fn new(bg: Rgb) -> Self {
        Self {
            pixels: vec![bg; LOGICAL_W * LOGICAL_H],
            drawn: vec![false; LOGICAL_W * LOGICAL_H],
        }
    }

    #[inline]
    pub fn pset(&mut self, x: i32, y: i32, col: Rgb) {
        if x >= 0 && (x as usize) < LOGICAL_W && y >= 0 && (y as usize) < LOGICAL_H {
            let idx = y as usize * LOGICAL_W + x as usize;
            self.pixels[idx] = col;
            self.drawn[idx] = true;
        }
    }

    #[inline]
    pub fn pclear(&mut self, x: i32, y: i32, bg: Rgb) {
        if x >= 0 && (x as usize) < LOGICAL_W && y >= 0 && (y as usize) < LOGICAL_H {
            let idx = y as usize * LOGICAL_W + x as usize;
            self.pixels[idx] = bg;
            self.drawn[idx] = false;
        }
    }

    #[inline]
    pub fn pget(&self, x: usize, y: usize) -> Rgb {
        self.pixels[y.min(LOGICAL_H - 1) * LOGICAL_W + x.min(LOGICAL_W - 1)]
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, col: Rgb) {
        for py in y..(y + h) {
            for px in x..(x + w) {
                self.pset(px, py, col);
            }
        }
    }

    /// Chamfered 16-bit game bevel box with 1px dark outline + 1px top/left highlight & bottom/right shadow.
    pub fn draw_bevel_box(
        &mut self,
        rect: (i32, i32, i32, i32),
        colors: (Rgb, Rgb, Rgb, Rgb),
    ) {
        let (x, y, w, h) = rect;
        let (fill, hi, lo, out) = colors;
        if w < 4 || h < 4 {
            return;
        }
        self.fill_rect(x + 1, y + 1, w - 2, h - 2, fill);
        for i in (x + 2)..(x + w - 2) {
            self.pset(i, y, out);
            self.pset(i, y + h - 1, out);
        }
        for j in (y + 2)..(y + h - 2) {
            self.pset(x, j, out);
            self.pset(x + w - 1, j, out);
        }
        self.pset(x + 1, y + 1, out);
        self.pset(x + w - 2, y + 1, out);
        self.pset(x + 1, y + h - 2, out);
        self.pset(x + w - 2, y + h - 2, out);
        for i in (x + 2)..(x + w - 2) {
            self.pset(i, y + 1, hi);
            self.pset(i, y + h - 2, lo);
        }
        for j in (y + 2)..(y + h - 2) {
            self.pset(x + 1, j, hi);
            self.pset(x + w - 2, j, lo);
        }
    }

    pub fn draw_bolt(&mut self, cx: i32, cy: i32, p: &PixelPalette) {
        self.fill_rect(cx - 1, cy - 1, 3, 3, p.outline);
        self.pset(cx - 1, cy - 1, p.metal);
        self.pset(cx, cy, p.chassis_lo);
    }

    pub fn draw_pixel_text(&mut self, x: i32, y: i32, text: &str, col: Rgb) {
        let mut cx = x;
        for ch in text.chars() {
            let g = font_glyph(ch);
            for (r, &row_bits) in g.iter().enumerate() {
                for c in 0..3 {
                    if ((row_bits >> (2 - c)) & 1) != 0 {
                        self.pset(cx + c, y + r as i32, col);
                    }
                }
            }
            cx += 4;
        }
    }

    pub fn draw_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, col: Rgb, thick: i32) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            if thick <= 1 {
                self.pset(x0, y0, col);
            } else {
                self.fill_rect(x0 - 1, y0 - 1, thick, thick, col);
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    pub fn draw_note_sprite(&mut self, x: i32, y: i32, col: Rgb, out: Rgb) {
        const PTS: [(i32, i32); 12] = [
            (2, 0),
            (3, 0),
            (4, 0),
            (2, 1),
            (4, 1),
            (2, 2),
            (2, 3),
            (1, 3),
            (0, 4),
            (1, 4),
            (2, 4),
            (1, 5),
        ];
        for (dx, dy) in PTS {
            for ox in -1..=1 {
                for oy in -1..=1 {
                    self.pset(x + dx + ox, y + dy + oy, out);
                }
            }
        }
        for (dx, dy) in PTS {
            self.pset(x + dx, y + dy, col);
        }
    }

    /// Nearest-neighbor integer upscale (`scale × scale` solid RGB24 blocks) so Kitty displays
    /// crisp pixel-art squares instead of bilinearly blurring low-res edges.
    pub fn upscale_nearest_rgb24(&self, scale: usize) -> Vec<u8> {
        let out_w = LOGICAL_W * scale;
        let out_h = LOGICAL_H * scale;
        let mut rgb = Vec::with_capacity(out_w * out_h * 3);
        let mut row_buf = Vec::with_capacity(out_w * 3);
        for ly in 0..LOGICAL_H {
            row_buf.clear();
            let row_slice = &self.pixels[ly * LOGICAL_W..(ly + 1) * LOGICAL_W];
            for &px in row_slice {
                for _ in 0..scale {
                    row_buf.extend_from_slice(&px);
                }
            }
            for _ in 0..scale {
                rgb.extend_from_slice(&row_buf);
            }
        }
        rgb
    }

    /// Nearest-neighbor integer upscale to RGBA32 (`scale × scale` solid blocks) with transparent
    /// alpha (`0`) for untouched background pixels so the deck blends seamlessly into ANY terminal
    /// background (including `TerminalNative` and semi-transparent terminals).
    pub fn upscale_nearest_rgba32(&self, scale: usize) -> Vec<u8> {
        let out_w = LOGICAL_W * scale;
        let out_h = LOGICAL_H * scale;
        let mut rgba = Vec::with_capacity(out_w * out_h * 4);
        let mut row_buf = Vec::with_capacity(out_w * 4);
        for ly in 0..LOGICAL_H {
            row_buf.clear();
            let base = ly * LOGICAL_W;
            for lx in 0..LOGICAL_W {
                let idx = base + lx;
                let px = if self.drawn[idx] {
                    let c = self.pixels[idx];
                    [c[0], c[1], c[2], 255]
                } else {
                    [0, 0, 0, 0]
                };
                for _ in 0..scale {
                    row_buf.extend_from_slice(&px);
                }
            }
            for _ in 0..scale {
                rgba.extend_from_slice(&row_buf);
            }
        }
        rgba
    }
}

#[inline]
fn dither_pick(x: i32, y: i32, c_a: Rgb, c_b: Rgb, level_0_to_4: u8) -> Rgb {
    let bx = (x.rem_euclid(2)) as usize;
    let by = (y.rem_euclid(2)) as usize;
    if BAYER2[by][bx] < level_0_to_4 {
        c_b
    } else {
        c_a
    }
}

fn draw_studio_backdrop(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    // Subtle retro 16-bit studio horizon + twinkling pixel stars & bottom mini VU LEDs.
    let star_phase = if playing { (step / 3) % 4 } else { 0 };
    let stars = [(22, 10), (54, 7), (138, 8), (170, 12), (96, 6)];
    for (i, &(sx, sy)) in stars.iter().enumerate() {
        let col = if (i as u32 + star_phase).is_multiple_of(2) {
            p.accent_hi
        } else {
            p.chassis_hi
        };
        cv.pset(sx, sy, col);
        if (i as u32 + star_phase).is_multiple_of(4) {
            cv.pset(sx - 1, sy, p.chassis_hi);
            cv.pset(sx + 1, sy, p.chassis_hi);
            cv.pset(sx, sy - 1, p.chassis_hi);
            cv.pset(sx, sy + 1, p.chassis_hi);
        }
    }
    // Studio desk shelf line under the hardware deck.
    cv.fill_rect(12, 124, LOGICAL_W as i32 - 24, 2, p.outline);
    cv.fill_rect(14, 126, LOGICAL_W as i32 - 28, 8, p.chassis_lo);
    cv.fill_rect(14, 126, LOGICAL_W as i32 - 28, 1, p.chassis_hi);
    // Mini 16-bit LED VU strip embedded on the front of the studio shelf.
    for b in 0..16 {
        let lx = 32 + b * 8;
        let lit = playing && ((b as u32 + step) % 5 < 3);
        let col = if !lit {
            p.well
        } else if b % 3 == 0 {
            p.accent
        } else if b % 3 == 1 {
            p.alt
        } else {
            p.warm
        };
        cv.fill_rect(lx, 129, 5, 3, col);
    }
}

fn render_vinyl(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    draw_studio_backdrop(cv, p, step, playing);
    let (bx, by, bw, bh) = (26, 20, 140, 100);
    cv.draw_bevel_box(
        (bx, by, bw, bh),
        (p.chassis, p.chassis_hi, p.chassis_lo, p.outline),
    );
    cv.draw_bolt(bx + 5, by + 5, p);
    cv.draw_bolt(bx + bw - 6, by + 5, p);
    cv.draw_bolt(bx + 5, by + bh - 6, p);
    cv.draw_bolt(bx + bw - 6, by + bh - 6, p);

    cv.draw_pixel_text(bx + 8, by + 8, "BILI-33", p.metal);

    let cx = bx + 60;
    let cy = by + 52;
    let r_max = 40i32;
    let rot = (step % 24) as f32 * (TAU / 24.0);

    for py in (cy - r_max - 3)..=(cy + r_max + 3) {
        for px in (cx - r_max - 3)..=(cx + r_max + 3) {
            let dx = (px - cx) as f32;
            let dy = (py - cy) as f32;
            let r = (dx * dx + dy * dy).sqrt();
            if r > r_max as f32 + 2.6 {
                continue;
            }
            if r > r_max as f32 + 1.4 {
                cv.pset(px, py, p.outline);
            } else if r > r_max as f32 - 0.6 {
                let ang = dy.atan2(dx);
                let tooth = (((ang + PI) / TAU) * 36.0 + (step % 2) as f32).floor() as i32 & 1;
                cv.pset(px, py, if tooth != 0 { p.metal_hi } else { p.chassis_lo });
            } else if r <= 2.2 {
                cv.pset(px, py, if r < 1.2 { p.metal_hi } else { p.outline });
            } else if r <= 14.0 {
                if r > 13.0 {
                    cv.pset(px, py, p.outline);
                    continue;
                }
                let ang = dy.atan2(dx) - rot;
                let (sa, ca) = ang.sin_cos();
                if (r - 10.2).abs() < 0.8 {
                    cv.pset(px, py, p.accent_hi);
                } else if ca > 0.25 {
                    cv.pset(px, py, if sa > 0.0 { p.accent_hi } else { p.accent });
                } else {
                    cv.pset(px, py, dither_pick(px, py, p.accent_lo, p.accent, 2));
                }
            } else {
                let ang = dy.atan2(dx);
                let sheen_axis = (ang + 0.72).cos().abs();
                let rot_ang = ang - rot;
                let groove_ring = (r as i32) % 4 == 0;
                let spin_tick = groove_ring && (rot_ang * 2.0).cos() > 0.88;

                let mut col = if sheen_axis > 0.92 {
                    dither_pick(px, py, p.vinyl_sheen, p.vinyl_bright, 2)
                } else if sheen_axis > 0.78 {
                    dither_pick(px, py, p.vinyl_mid, p.vinyl_sheen, 3)
                } else if sheen_axis > 0.60 {
                    p.vinyl_mid
                } else if groove_ring {
                    dither_pick(px, py, p.vinyl_base, p.vinyl_mid, 2)
                } else {
                    p.vinyl_base
                };

                if spin_tick {
                    col = p.vinyl_bright;
                }
                cv.pset(px, py, col);
            }
        }
    }

    // Bottom-left power knob + LED + 33 RPM badge
    let (kx, ky) = (bx + 13, by + bh - 14);
    for py in (ky - 5)..=(ky + 5) {
        for px in (kx - 5)..=(kx + 5) {
            let r = (((px - kx).pow(2) + (py - ky).pow(2)) as f32).sqrt();
            if r <= 5.2 {
                let c = if r > 4.1 {
                    p.outline
                } else if r > 3.0 {
                    p.metal_lo
                } else {
                    p.well
                };
                cv.pset(px, py, c);
            }
        }
    }
    cv.pset(kx, ky - 2, p.metal_hi);

    let led_col = if playing {
        if (step & 4) != 0 { p.accent_hi } else { p.led_on }
    } else {
        p.led_off
    };
    cv.fill_rect(bx + 11, by + bh - 25, 3, 3, p.outline);
    cv.pset(bx + 12, by + bh - 24, led_col);
    cv.draw_pixel_text(bx + 20, by + bh - 16, "33", p.accent);

    // Bottom-right pitch fader
    let (fx, fy) = (bx + bw - 16, by + 54);
    cv.fill_rect(fx - 2, fy, 5, 34, p.outline);
    cv.fill_rect(fx - 1, fy + 1, 3, 32, p.well);
    for t in 0..=6 {
        cv.pset(fx - 5, fy + 2 + t * 5, p.metal_lo);
    }
    cv.fill_rect(fx - 4, fy + 14, 9, 5, p.outline);
    cv.fill_rect(fx - 3, fy + 15, 7, 3, p.metal);
    cv.pset(fx - 2, fy + 16, p.accent);

    // Top-right gimbal pivot + dynamic pixel tonearm (drops on record when playing, parks when paused)
    let (gx, gy) = (bx + bw - 22, by + 22);
    for py in (gy - 10)..=(gy + 10) {
        for px in (gx - 10)..=(gx + 10) {
            let r = (((px - gx).pow(2) + (py - gy).pow(2)) as f32).sqrt();
            if r <= 10.2 {
                let c = if r > 9.1 {
                    p.outline
                } else if r > 7.2 {
                    p.metal
                } else if r > 4.2 {
                    p.well
                } else {
                    p.metal_hi
                };
                cv.pset(px, py, c);
            }
        }
    }

    let (elbow_x, elbow_y, head_x, head_y) = if playing {
        (gx - 9, gy + 34, gx - 24, gy + 50)
    } else {
        (gx - 2, gy + 36, gx - 4, gy + 52)
    };

    // Drop shadow + outlined metallic tonearm + headshell cartridge
    cv.draw_line(gx + 1, gy + 3, elbow_x + 2, elbow_y + 2, p.outline, 2);
    cv.draw_line(elbow_x + 2, elbow_y + 2, head_x + 2, head_y + 2, p.outline, 2);
    cv.draw_line(gx, gy, elbow_x, elbow_y, p.outline, 3);
    cv.draw_line(elbow_x, elbow_y, head_x, head_y, p.outline, 3);
    cv.draw_line(gx, gy, elbow_x, elbow_y, p.metal_hi, 1);
    cv.draw_line(elbow_x, elbow_y, head_x, head_y, p.metal_hi, 1);
    cv.fill_rect(head_x - 3, head_y - 2, 6, 6, p.outline);
    cv.fill_rect(head_x - 2, head_y - 1, 4, 4, p.accent);
    cv.pset(head_x - 1, head_y, p.accent_hi);
}

fn render_cassette(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    draw_studio_backdrop(cv, p, step, playing);
    let (bx, by, bw, bh) = (22, 24, 148, 92);
    cv.draw_bevel_box(
        (bx, by, bw, bh),
        (p.chassis, p.chassis_hi, p.chassis_lo, p.outline),
    );
    cv.draw_bolt(bx + 5, by + 5, p);
    cv.draw_bolt(bx + bw - 6, by + 5, p);
    cv.draw_bolt(bx + 5, by + bh - 6, p);
    cv.draw_bolt(bx + bw - 6, by + bh - 6, p);

    // Sticker label with retro stripes & bitmap typography
    let (lx, ly, lw, lh) = (bx + 11, by + 10, bw - 22, 56);
    cv.draw_bevel_box(
        (lx, ly, lw, lh),
        (p.paper, p.paper_hi, p.paper_lo, p.outline),
    );
    cv.fill_rect(lx + 2, ly + 15, lw - 4, 3, p.accent);
    cv.fill_rect(lx + 2, ly + 19, lw - 4, 2, p.warm);
    cv.fill_rect(lx + 2, ly + lh - 14, lw - 4, 2, p.alt);

    cv.draw_pixel_text(lx + 26, ly + 6, "BILIMUSIC C90", p.outline);
    cv.draw_pixel_text(lx + 30, ly + lh - 9, "STEREO HI-FI", p.chassis_lo);

    // Recessed dark center tape window
    let (wx, wy, ww, wh) = (bx + 28, by + 30, bw - 56, 28);
    cv.draw_bevel_box(
        (wx, wy, ww, wh),
        (p.well, p.outline, p.chassis_hi, p.outline),
    );

    let lhx = wx + 22;
    let rhx = wx + ww - 23;
    let hy = wy + 14;
    let rot = (step % 12) as f32 * (TAU / 12.0);

    // Left & right wound magnetic tape spools
    for py in (wy + 3)..(wy + wh - 3) {
        for px in (wx + 3)..(wx + ww - 3) {
            let dl = (((px - lhx).pow(2) + (py - hy).pow(2)) as f32).sqrt();
            let dr = (((px - rhx).pow(2) + (py - hy).pow(2)) as f32).sqrt();
            if (dl > 10.5 && dl < 20.0) || (dr > 10.5 && dr < 16.5) {
                cv.pset(px, py, dither_pick(px, py, p.chassis_lo, p.alt, 1));
            }
        }
    }

    // Center tape ribbon window + moving glint when playing
    cv.draw_bevel_box(
        (wx + 36, wy + 5, ww - 72, wh - 10),
        (p.vinyl_base, p.outline, p.chassis_lo, p.outline),
    );
    if playing {
        let span = (ww - 80).max(1) as u32;
        let glint_x = wx + 39 + ((step * 2) % span) as i32;
        cv.fill_rect(glint_x, wy + 7, 2, wh - 14, p.accent);
    }

    // Dual 6-tooth pixel sprocket reels
    for hx in [lhx, rhx] {
        for py in (hy - 11)..=(hy + 11) {
            for px in (hx - 11)..=(hx + 11) {
                let dx = (px - hx) as f32;
                let dy = (py - hy) as f32;
                let r = (dx * dx + dy * dy).sqrt();
                if r > 10.6 {
                    continue;
                }
                if r > 9.4 {
                    cv.pset(px, py, p.outline);
                } else if r > 7.4 {
                    cv.pset(px, py, p.metal_hi);
                } else if r > 3.6 {
                    let ang = dy.atan2(dx) - rot;
                    let tooth = (ang * 6.0).cos() > 0.35;
                    cv.pset(px, py, if tooth { p.metal_hi } else { p.well });
                } else {
                    cv.pset(px, py, if r < 2.2 { p.well } else { p.metal });
                }
            }
        }
    }

    // Bottom trapezoid tape-head bridge + capstan holes
    let (tx, ty, tw, th) = (bx + 28, by + bh - 20, bw - 56, 19);
    cv.draw_bevel_box(
        (tx, ty, tw, th),
        (p.chassis_lo, p.chassis_hi, p.outline, p.outline),
    );
    for hx in [tx + 16, tx + tw - 17, tx + 32, tx + tw - 33] {
        cv.fill_rect(hx - 2, ty + 8, 5, 5, p.outline);
        cv.fill_rect(hx - 1, ty + 9, 3, 3, p.well);
    }
    cv.draw_bolt(bx + (bw / 2), ty + 5, p);
}

fn render_cd(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    draw_studio_backdrop(cv, p, step, playing);
    let (bx, by, bw, bh) = (38, 19, 116, 102);
    cv.draw_bevel_box(
        (bx, by, bw, bh),
        (p.well, p.chassis_hi, p.chassis_lo, p.outline),
    );
    cv.draw_bolt(bx + 5, by + 5, p);
    cv.draw_bolt(bx + bw - 6, by + 5, p);
    cv.draw_bolt(bx + 5, by + bh - 6, p);
    cv.draw_bolt(bx + bw - 6, by + bh - 6, p);

    cv.draw_pixel_text(bx + 9, by + 8, "CD-DA", p.metal_lo);
    cv.fill_rect(bx + bw - 14, by + 8, 3, 3, p.outline);
    cv.pset(
        bx + bw - 13,
        by + 9,
        if playing { p.led_on } else { p.led_off },
    );

    let cx = bx + (bw / 2);
    let cy = by + 53;
    let r_max = 41i32;
    let rot = (step % 24) as f32 * (TAU / 24.0);
    let rainbow: [Rgb; 5] = [p.accent_hi, p.accent, p.alt, p.alt_hi, p.warm];

    for py in (cy - r_max - 2)..=(cy + r_max + 2) {
        for px in (cx - r_max - 2)..=(cx + r_max + 2) {
            let dx = (px - cx) as f32;
            let dy = (py - cy) as f32;
            let r = (dx * dx + dy * dy).sqrt();
            if r > r_max as f32 + 1.2 {
                continue;
            }
            if r > r_max as f32 - 0.2 {
                cv.pset(px, py, p.outline);
                continue;
            }
            if r > r_max as f32 - 1.5 {
                cv.pset(px, py, p.metal_hi);
                continue;
            }

            if r < 6.0 {
                cv.pset(px, py, if r > 4.8 { p.outline } else { p.bg });
            } else if r < 13.5 {
                if (r - 12.8).abs() < 0.8 {
                    cv.pset(px, py, p.metal_hi);
                } else {
                    cv.pset(px, py, dither_pick(px, py, p.chassis_lo, p.metal_lo, 2));
                }
            } else {
                let ang = dy.atan2(dx) - rot;
                let lobe = (ang * 2.0).cos();
                let abs_lobe = lobe.abs();

                if abs_lobe > 0.52 {
                    let band_f = (ang * 2.2 + r * 0.14).rem_euclid(5.0);
                    let idx_a = (band_f as usize) % 5;
                    let idx_b = (idx_a + 1) % 5;
                    let frac = ((band_f - idx_a as f32) * 4.0) as u8;
                    let prism = dither_pick(px, py, rainbow[idx_a], rainbow[idx_b], frac);
                    let col = if abs_lobe > 0.86 {
                        dither_pick(px, py, prism, p.metal_hi, 2)
                    } else {
                        prism
                    };
                    cv.pset(px, py, col);
                } else {
                    let ring = (r as i32) % 6 == 0;
                    let base = if lobe > 0.0 { p.metal } else { p.metal_lo };
                    let col = if ring {
                        dither_pick(px, py, base, p.metal_hi, 2)
                    } else {
                        base
                    };
                    cv.pset(px, py, col);
                }
            }
        }
    }
}

/// Draw a filled pixel ellipse with optional 1px outline.
fn draw_filled_ellipse(
    cv: &mut LogicalCanvas,
    cx: i32,
    cy: i32,
    rx: f32,
    ry: f32,
    fill: Rgb,
    outline: Option<Rgb>,
) {
    let x0 = cx - rx.ceil() as i32 - 2;
    let x1 = cx + rx.ceil() as i32 + 2;
    let y0 = cy - ry.ceil() as i32 - 2;
    let y1 = cy + ry.ceil() as i32 + 2;
    for py in y0..=y1 {
        for px in x0..=x1 {
            let nx = (px - cx) as f32 / rx;
            let ny = (py - cy) as f32 / ry;
            let d = nx * nx + ny * ny;
            if d <= 1.0 {
                cv.pset(px, py, fill);
            } else if let Some(out) = outline {
                let onx = (px - cx) as f32 / (rx + 1.5);
                let ony = (py - cy) as f32 / (ry + 1.5);
                if onx * onx + ony * ony <= 1.0 {
                    cv.pset(px, py, out);
                }
            }
        }
    }
}

/// Classic Bilibili 16-bit Pixel Little TV (`小电视`):
/// Iconic Bilibili pink shell, V-shaped antennas, crisp cream CRT screen with `( ´ ω ` )` face,
/// blush cheeks, and stubby feet. Shivers/bounces rhythmically with beat motion lines when playing,
/// and stays completely still when paused.
fn render_bili_tv(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    // Classic Bilibili pink palette harmonized with dark outline.
    let shell_hi: Rgb = [255, 174, 200];
    let shell_main: Rgb = [251, 114, 153];
    let shell_lo: Rgb = [194, 58, 102];
    let screen_bg: Rgb = [248, 250, 255];
    let screen_shade: Rgb = [226, 232, 244];
    let screen_glare: Rgb = [255, 255, 255];
    let face_ink: Rgb = [28, 28, 38];
    let blush: Rgb = [255, 146, 178];
    let antenna_tip: Rgb = [255, 214, 112];

    // 8-frame lively shiver/bounce when playing; zero offset when paused.
    let (dx, dy, ant_tilt, squash): (i32, i32, i32, i32) = if playing {
        match step % 8 {
            0 => (-3, -2, 2, 0),
            1 => (3, 0, -2, 1),
            2 => (-2, -3, 1, 0),
            3 => (2, 1, -1, 1),
            4 => (-3, -1, 2, 0),
            5 => (3, -2, -2, 0),
            6 => (-2, 1, 1, 1),
            _ => (2, -1, -1, 0),
        }
    } else {
        (0, 0, 0, 0)
    };

    // Cozy 16-bit starry night window + pixel desk backdrop behind the Bili TV!
    let star_tick = if playing { step / 3 } else { 0 };
    for (i, &(sx, sy)) in [
        (24, 14),
        (48, 22),
        (76, 10),
        (124, 12),
        (152, 20),
        (172, 13),
        (30, 44),
        (164, 46),
    ]
    .iter()
    .enumerate()
    {
        let bright = (i as u32 + star_tick).is_multiple_of(3);
        if bright {
            draw_pixel_star(cv, sx, sy, p.warm);
        } else {
            cv.pset(sx, sy, p.chassis_hi);
        }
    }
    // Cute pixel crescent moon in upper-left sky (transparent cutout so it blends with any theme).
    draw_filled_ellipse(cv, 28, 22, 7.0, 7.0, p.warm, Some(p.outline));
    for py in 14..=26 {
        for px in 25..=37 {
            let dx = (px - 31) as f32 / 6.0;
            let dy = (py - 20) as f32 / 6.0;
            if dx * dx + dy * dy <= 1.0 {
                cv.pclear(px, py, p.bg);
            }
        }
    }

    // Retro pixel wooden/console desk ledge under the TV.
    cv.fill_rect(10, 114, LOGICAL_W as i32 - 20, 2, p.outline);
    cv.fill_rect(12, 116, LOGICAL_W as i32 - 24, 18, p.chassis_lo);
    cv.fill_rect(12, 116, LOGICAL_W as i32 - 24, 2, p.chassis_hi);
    for dx_pl in (20..(LOGICAL_W as i32 - 20)).step_by(24) {
        cv.fill_rect(dx_pl, 120, 14, 2, p.chassis);
    }

    // Soft ground shadow directly beneath the TV (shrinks slightly when bouncing up).
    let shadow_rx = (44 - dy.min(0).abs() * 2) as f32;
    draw_filled_ellipse(cv, 96, 118, shadow_rx, 5.0, p.well, None);

    let bw = 96;
    let bh = 62 - squash * 2;
    let bx = (LOGICAL_W as i32 - bw) / 2 + dx;
    let by = 46 + dy + squash * 2;

    // Two stubby TV feet anchored beneath the shell.
    let foot_y = by + bh - 1;
    cv.draw_bevel_box(
        (bx + 16, foot_y, 14, 8),
        (shell_lo, shell_main, p.outline, p.outline),
    );
    cv.draw_bevel_box(
        (bx + bw - 30, foot_y, 14, 8),
        (shell_lo, shell_main, p.outline, p.outline),
    );

    // V-shaped antennas sprouting from the top center of the TV.
    let ant_base_l = (bx + bw / 2 - 7, by + 1);
    let ant_tip_l = (bx + bw / 2 - 26 + ant_tilt, by - 16 - (ant_tilt.abs() / 2));
    let ant_base_r = (bx + bw / 2 + 7, by + 1);
    let ant_tip_r = (bx + bw / 2 + 26 + ant_tilt, by - 16 - (ant_tilt.abs() / 2));

    // Dark outline behind antennas, then pink core + golden tips.
    cv.draw_line(ant_base_l.0, ant_base_l.1, ant_tip_l.0, ant_tip_l.1, p.outline, 5);
    cv.draw_line(ant_base_l.0, ant_base_l.1, ant_tip_l.0, ant_tip_l.1, shell_main, 3);
    cv.draw_line(ant_base_r.0, ant_base_r.1, ant_tip_r.0, ant_tip_r.1, p.outline, 5);
    cv.draw_line(ant_base_r.0, ant_base_r.1, ant_tip_r.0, ant_tip_r.1, shell_main, 3);
    draw_filled_ellipse(cv, ant_tip_l.0, ant_tip_l.1, 3.0, 3.0, antenna_tip, Some(p.outline));
    draw_filled_ellipse(cv, ant_tip_r.0, ant_tip_r.1, 3.0, 3.0, antenna_tip, Some(p.outline));

    // Main TV body with chunky 16-bit bevel + 2px outer dark outline.
    cv.fill_rect(bx - 1, by, bw + 2, bh, p.outline);
    cv.fill_rect(bx, by - 1, bw, bh + 2, p.outline);
    cv.draw_bevel_box((bx, by, bw, bh), (shell_main, shell_hi, shell_lo, p.outline));
    // Extra highlight stripe along top bezel.
    cv.fill_rect(bx + 6, by + 2, bw - 12, 2, shell_hi);

    // Inner recessed CRT screen bezel + bright screen.
    let (sx, sy, sw, sh) = (bx + 9, by + 8, bw - 18, bh - 16);
    cv.draw_bevel_box(
        (sx, sy, sw, sh),
        (screen_bg, screen_shade, screen_shade, p.outline),
    );
    // Subtle pixel scanline tint on alternate rows + top-left CRT glass sheen.
    for row in (sy + 3)..(sy + sh - 3) {
        if (row - sy) % 4 == 0 {
            for col in (sx + 3)..(sx + sw - 3) {
                cv.pset(col, row, screen_shade);
            }
        }
    }
    cv.fill_rect(sx + 4, sy + 3, 14, 2, screen_glare);
    cv.fill_rect(sx + 4, sy + 5, 6, 2, screen_glare);

    // Iconic Bilibili `( ´ ω ` )` face centered on the CRT screen.
    let fcx = sx + sw / 2;
    let fcy = sy + sh / 2 + if playing { (step % 2) as i32 - 1 } else { 0 };

    // Left slanted eye `/` and right slanted eye `\` (matching the classic Bilibili pixel TV).
    cv.draw_line(fcx - 22, fcy - 4, fcx - 11, fcy - 10, face_ink, 3);
    cv.draw_line(fcx + 11, fcy - 10, fcx + 22, fcy - 4, face_ink, 3);

    // Cute pixel `ω` mouth in the center.
    // Left U-curve of ω
    cv.draw_line(fcx - 11, fcy + 2, fcx - 9, fcy + 9, face_ink, 3);
    cv.draw_line(fcx - 9, fcy + 9, fcx - 3, fcy + 9, face_ink, 3);
    cv.draw_line(fcx - 3, fcy + 9, fcx, fcy + 3, face_ink, 3);
    // Right U-curve of ω
    cv.draw_line(fcx, fcy + 3, fcx + 3, fcy + 9, face_ink, 3);
    cv.draw_line(fcx + 3, fcy + 9, fcx + 9, fcy + 9, face_ink, 3);
    cv.draw_line(fcx + 9, fcy + 9, fcx + 11, fcy + 2, face_ink, 3);

    // Rosy pixel blush cheeks.
    cv.fill_rect(fcx - 27, fcy + 1, 7, 3, blush);
    cv.fill_rect(fcx + 21, fcy + 1, 7, 3, blush);

    // Power LED dot on bottom-right TV bezel.
    let led_col = if playing && (step % 4) < 3 {
        p.led_on
    } else {
        p.led_off
    };
    cv.fill_rect(bx + bw - 14, by + bh - 6, 4, 3, p.outline);
    cv.fill_rect(bx + bw - 13, by + bh - 5, 2, 1, led_col);

    // Shiver/vibe motion arcs `((` and `))` outside the TV when playing!
    if playing {
        let pulse = (step % 2) as i32;
        let lx = bx - 8 - pulse * 2;
        let rx = bx + bw + 6 + pulse * 2;
        let vy = by + 16;
        // Left shake marks
        cv.draw_line(lx, vy, lx - 2, vy + 7, p.accent_hi, 2);
        cv.draw_line(lx - 2, vy + 7, lx, vy + 14, p.accent_hi, 2);
        // Right shake marks
        cv.draw_line(rx, vy, rx + 2, vy + 7, p.accent_hi, 2);
        cv.draw_line(rx + 2, vy + 7, rx, vy + 14, p.accent_hi, 2);
    }
}

/// 16-bit Pixel Fall Guy (`糖豆人`):
/// Cheerful jelly-bean character on a scrolling pastel game track.
/// Runs, hops, waves arms, and kicks dust puffs like a platformer game when playing;
/// stands calmly on the stage when paused.
fn render_fall_guy(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    // Vibrant Fall Guys coral-pink bean palette + golden crown + pastel game tiles.
    let bean_hi: Rgb = [255, 172, 204];
    let bean_main: Rgb = [255, 92, 148];
    let bean_lo: Rgb = [196, 48, 102];
    let face_bg: Rgb = [250, 248, 252];
    let face_rim: Rgb = [212, 208, 220];
    let eye_col: Rgb = [24, 24, 34];
    let crown_hi: Rgb = [255, 240, 148];
    let crown_main: Rgb = [255, 196, 54];
    let crown_lo: Rgb = [198, 132, 24];
    let tile_a: Rgb = p.accent;
    let tile_b: Rgb = p.alt;
    let tile_top: Rgb = p.accent_hi;

    // 0. Festive 16-bit Fall Guys sky arena backdrop (drifting pastel pixel clouds + bunting flags!).
    let cloud_shift = if playing { (step as i32 * 2) % 192 } else { 0 };
    for &(base_x, cy_c, r_c) in &[(34, 24, 9.0f32), (146, 30, 11.0), (96, 18, 7.0)] {
        let cx_c = ((base_x - cloud_shift).rem_euclid(LOGICAL_W as i32 + 32)) - 16;
        draw_filled_ellipse(cv, cx_c, cy_c, r_c, r_c * 0.65, p.chassis, Some(p.outline));
        draw_filled_ellipse(
            cv,
            cx_c - (r_c * 0.6) as i32,
            cy_c + 2,
            r_c * 0.7,
            r_c * 0.5,
            p.chassis_hi,
            None,
        );
        draw_filled_ellipse(
            cv,
            cx_c + (r_c * 0.6) as i32,
            cy_c + 2,
            r_c * 0.65,
            r_c * 0.5,
            p.chassis,
            None,
        );
    }
    // Colorful pixel pennant banner across the top of the arena.
    cv.draw_line(12, 8, LOGICAL_W as i32 - 12, 8, p.chassis_hi, 1);
    for (idx, fx) in (18..(LOGICAL_W as i32 - 18)).step_by(14).enumerate() {
        let flag_col = match idx % 3 {
            0 => tile_a,
            1 => crown_main,
            _ => bean_main,
        };
        cv.fill_rect(fx, 9, 8, 2, flag_col);
        cv.fill_rect(fx + 1, 11, 6, 2, flag_col);
        cv.fill_rect(fx + 3, 13, 2, 2, flag_col);
    }

    // 1. Mini Fall Guys game track floor at the bottom (scrolls left when playing!).
    let floor_y = 114;
    let floor_h = 16;
    let floor_x = 14;
    let floor_w = LOGICAL_W as i32 - 28;
    cv.fill_rect(floor_x - 1, floor_y - 1, floor_w + 2, floor_h + 2, p.outline);
    let scroll = if playing { (step as i32 * 4) % 24 } else { 0 };
    for px in floor_x..(floor_x + floor_w) {
        let tile_idx = ((px - floor_x + scroll) / 12) & 1;
        let base_col = if tile_idx == 0 { tile_a } else { tile_b };
        for py in floor_y..(floor_y + floor_h) {
            let col = if py <= floor_y + 1 {
                tile_top
            } else if py >= floor_y + floor_h - 3 {
                p.chassis_lo
            } else {
                dither_pick(px, py, base_col, p.chassis, 1)
            };
            cv.pset(px, py, col);
        }
    }

    // 8-frame game run/dance kinematics when playing; still idle pose when paused.
    let phase = if playing { step % 8 } else { 0 };
    let (hop_y, lean_x, l_arm_dy, r_arm_dy, l_leg_dx, l_leg_dy, r_leg_dx, r_leg_dy): (
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
    ) = if playing {
        match phase {
            0 => (-4, 0, -10, 6, -8, -4, 8, 1),
            1 => (-7, 1, -13, 8, -10, -6, 10, -2),
            2 => (-4, 1, -6, 4, -5, -2, 5, 1),
            3 => (0, 0, 2, -2, 0, 1, 0, 1),
            4 => (-4, 0, 6, -10, 8, 1, -8, -4),
            5 => (-7, -1, 8, -13, 10, -2, -10, -6),
            6 => (-4, -1, 4, -6, 5, 1, -5, -2),
            _ => (0, 0, -2, 2, 0, 1, 0, 1),
        }
    } else {
        (0, 0, 4, 4, -7, 0, 7, 0)
    };

    let cx = LOGICAL_W as i32 / 2 + lean_x;
    let body_cy = 80 + hop_y;

    // Ground shadow on the track (shrinks as the bean jumps higher).
    let shadow_rx = (22 - hop_y.abs()).max(12) as f32;
    draw_filled_ellipse(cv, cx, floor_y + 3, shadow_rx, 3.5, p.well, None);

    // Running pixel dust puffs behind the feet when playing!
    if playing && matches!(phase, 1 | 2 | 5 | 6) {
        let puff_x = cx - 28 - (phase as i32 % 3) * 4;
        let puff_y = floor_y - 3 - (phase as i32 % 2) * 2;
        draw_filled_ellipse(cv, puff_x, puff_y, 5.0, 4.0, p.paper, Some(p.outline));
        draw_filled_ellipse(cv, puff_x - 7, puff_y + 2, 3.0, 2.5, p.paper_lo, Some(p.outline));
    }

    // 2. Stubby animated legs/feet.
    let leg_base_y = body_cy + 25;
    let l_foot = (cx + l_leg_dx - 2, (leg_base_y + l_leg_dy).min(floor_y));
    let r_foot = (cx + r_leg_dx + 2, (leg_base_y + r_leg_dy).min(floor_y));
    draw_filled_ellipse(cv, l_foot.0, l_foot.1, 6.5, 5.5, bean_lo, Some(p.outline));
    draw_filled_ellipse(cv, r_foot.0, r_foot.1, 6.5, 5.5, bean_main, Some(p.outline));

    // 3. Stubby animated arms (waving happily!).
    let shoulder_y = body_cy + 2;
    let l_hand = (cx - 25, shoulder_y + l_arm_dy);
    let r_hand = (cx + 25, shoulder_y + r_arm_dy);
    cv.draw_line(cx - 17, shoulder_y, l_hand.0, l_hand.1, p.outline, 9);
    cv.draw_line(cx - 17, shoulder_y, l_hand.0, l_hand.1, bean_main, 6);
    draw_filled_ellipse(cv, l_hand.0, l_hand.1, 4.5, 4.5, bean_hi, Some(p.outline));

    cv.draw_line(cx + 17, shoulder_y, r_hand.0, r_hand.1, p.outline, 9);
    cv.draw_line(cx + 17, shoulder_y, r_hand.0, r_hand.1, bean_main, 6);
    draw_filled_ellipse(cv, r_hand.0, r_hand.1, 4.5, 4.5, bean_hi, Some(p.outline));

    // 4. Classic chubby jelly-bean torso (slightly wider at bottom, rounded at top).
    let rx_top = 18.0f32;
    let rx_bot = 21.0f32;
    let ry = 27.0f32;
    for py in (body_cy - 30)..=(body_cy + 30) {
        for px in (cx - 24)..=(cx + 24) {
            let ny = (py - body_cy) as f32 / ry;
            let t = ((ny + 1.0) * 0.5).clamp(0.0, 1.0);
            let rx = rx_top + (rx_bot - rx_top) * t;
            let nx = (px - cx) as f32 / rx;
            let d = nx * nx + ny * ny;
            if d <= 1.0 {
                // Cel-shaded 16-bit jelly-bean lighting (bright top-left, deep bottom-right).
                let col = if nx < -0.25 && ny < -0.15 {
                    bean_hi
                } else if ny > 0.45 || nx > 0.55 {
                    dither_pick(px, py, bean_main, bean_lo, 2)
                } else {
                    bean_main
                };
                cv.pset(px, py, col);
            } else {
                let onx = (px - cx) as f32 / (rx + 2.0);
                let ony = (py - body_cy) as f32 / (ry + 2.0);
                if onx * onx + ony * ony <= 1.0 {
                    cv.pset(px, py, p.outline);
                }
            }
        }
    }

    // Little sporty cyan belt/stripe around the belly.
    for px in (cx - 19)..=(cx + 19) {
        let nx = (px - cx) as f32 / 20.5;
        if nx * nx < 0.88 {
            cv.pset(px, body_cy + 14, tile_top);
            cv.pset(px, body_cy + 15, tile_a);
            cv.pset(px, body_cy + 16, tile_a);
        }
    }

    // 5. Classic white Fall Guys faceplate + cute blinking pill eyes.
    let face_cy = body_cy - 6;
    draw_filled_ellipse(cv, cx, face_cy, 12.5, 9.5, face_rim, Some(p.outline));
    draw_filled_ellipse(cv, cx, face_cy - 1, 11.0, 8.0, face_bg, None);

    let blinking = playing && (step % 16) == 15;
    if blinking {
        // Happy closed blink `-  -`
        cv.fill_rect(cx - 7, face_cy - 1, 4, 2, eye_col);
        cv.fill_rect(cx + 3, face_cy - 1, 4, 2, eye_col);
    } else {
        // Two cute vertical pill eyes with 1px white sparkle!
        cv.fill_rect(cx - 6, face_cy - 5, 3, 7, eye_col);
        cv.pset(cx - 5, face_cy - 4, screen_sparkle());
        cv.fill_rect(cx + 3, face_cy - 5, 3, 7, eye_col);
        cv.pset(cx + 4, face_cy - 4, screen_sparkle());
    }

    // 6. Cute little golden Fall Guys victory crown on top of the head!
    let crown_y = body_cy - 33;
    cv.fill_rect(cx - 9, crown_y + 1, 18, 7, p.outline);
    cv.fill_rect(cx - 8, crown_y + 2, 16, 5, crown_main);
    cv.fill_rect(cx - 8, crown_y + 5, 16, 2, crown_lo);
    // Three crown peaks
    for peak_x in [cx - 7, cx, cx + 7] {
        cv.fill_rect(peak_x - 2, crown_y - 3, 5, 5, p.outline);
        cv.fill_rect(peak_x - 1, crown_y - 2, 3, 4, crown_hi);
    }
    // Center gem
    cv.fill_rect(cx - 1, crown_y + 3, 2, 2, tile_a);

    // 7. Tiny celebratory pixel stars when playing!
    if playing {
        let s1_y = 22 + ((step % 4) as i32);
        let s2_y = 28 - ((step % 4) as i32);
        draw_pixel_star(cv, 36, s1_y, p.warm);
        draw_pixel_star(cv, LOGICAL_W as i32 - 36, s2_y, tile_top);
    }
}

#[inline]
fn screen_sparkle() -> Rgb {
    [255, 255, 255]
}

fn draw_pixel_star(cv: &mut LogicalCanvas, cx: i32, cy: i32, col: Rgb) {
    cv.pset(cx, cy, col);
    cv.pset(cx - 1, cy, col);
    cv.pset(cx + 1, cy, col);
    cv.pset(cx, cy - 1, col);
    cv.pset(cx, cy + 1, col);
}

/// Classic 16-bit Arcade Pac-Man (`吃豆人`):
/// Neon-blue double-line maze corridor, bright yellow chomping Pac-Man eating scrolling
/// golden pellets & a pulsing power pellet, with a classic red arcade ghost (Blinky) chasing
/// behind with animated wavy skirt and darting eyes. Freezes cleanly when paused.
fn render_pac_man(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    let wall_hi: Rgb = [104, 174, 255];
    let wall_main: Rgb = [36, 98, 232];
    let wall_lo: Rgb = [18, 46, 128];
    let pac_hi: Rgb = [255, 248, 142];
    let pac_main: Rgb = [255, 214, 24];
    let pac_lo: Rgb = [214, 148, 12];
    let pellet_col: Rgb = [255, 224, 152];
    let power_hi: Rgb = [255, 250, 210];
    let ghost_hi: Rgb = [255, 134, 134];
    let ghost_main: Rgb = [242, 48, 62];
    let ghost_lo: Rgb = [166, 22, 40];
    let eye_white: Rgb = [248, 250, 255];
    let pupil_blue: Rgb = [32, 84, 220];

    let (mx, my, mw, mh) = (12, 16, LOGICAL_W as i32 - 24, 114);
    // Full arcade cabinet dark maze screen.
    cv.fill_rect(mx, my, mw, mh, p.well);

    // Helper closure-style blocks for classic neon-blue arcade maze walls.
    let draw_maze_wall = |cv: &mut LogicalCanvas, x: i32, y: i32, w: i32, h: i32| {
        cv.fill_rect(x, y, w, h, p.outline);
        cv.fill_rect(x + 1, y + 1, w - 2, h - 2, wall_main);
        if w > 6 && h > 6 {
            cv.fill_rect(x + 3, y + 3, w - 6, h - 6, wall_lo);
        }
        cv.fill_rect(x + 2, y + 1, w - 4, 1, wall_hi);
    };

    // Outer top & bottom neon-blue arcade borders + upper/lower maze chambers!
    draw_maze_wall(cv, mx, my, mw, 6);
    draw_maze_wall(cv, mx, my + mh - 6, mw, 6);
    // Upper maze blocks (with side alleys & dots)
    draw_maze_wall(cv, mx + 12, my + 12, 34, 16);
    draw_maze_wall(cv, mx + 60, my + 12, 48, 16);
    draw_maze_wall(cv, mx + 122, my + 12, 34, 16);
    // Upper lane decorative dots
    for dx_d in [mx + 53, mx + 115] {
        cv.fill_rect(dx_d, my + 18, 3, 3, pellet_col);
    }

    // Main central chase corridor double walls (y = my+34 and y = my+82)
    draw_maze_wall(cv, mx, my + 34, mw, 6);
    draw_maze_wall(cv, mx, my + 82, mw, 6);

    // Lower maze blocks + bonus pixel cherry!
    draw_maze_wall(cv, mx + 12, my + 94, 42, 12);
    draw_maze_wall(cv, mx + 114, my + 94, 42, 12);
    // Cute 16-bit arcade cherry bonus in the center bottom alcove!
    let ch_x = mx + mw / 2;
    let ch_y = my + 101;
    cv.draw_line(ch_x - 3, ch_y - 2, ch_x + 1, ch_y - 7, p.led_on, 1);
    cv.draw_line(ch_x + 4, ch_y - 1, ch_x + 1, ch_y - 7, p.led_on, 1);
    draw_filled_ellipse(cv, ch_x - 3, ch_y, 3.0, 3.0, ghost_main, Some(p.outline));
    draw_filled_ellipse(cv, ch_x + 4, ch_y + 1, 3.0, 3.0, ghost_main, Some(p.outline));
    cv.pset(ch_x - 4, ch_y - 1, screen_sparkle());
    cv.pset(ch_x + 3, ch_y, screen_sparkle());

    // Arcade HUD score text above top maze wall + lives at bottom.
    cv.draw_pixel_text(mx + 4, my - 9, "1UP", p.accent_hi);
    cv.draw_pixel_text(mx + 22, my - 9, "20260", p.warm);
    cv.draw_pixel_text(mx + mw - 36, my - 9, "PAC-MAN", wall_hi);
    // Extra Pac-Man life icons at bottom-left below maze.
    for lx in [mx + 8, mx + 20] {
        draw_filled_ellipse(cv, lx, my + mh + 6, 4.0, 4.0, pac_main, Some(p.outline));
        for py in (my + mh + 5)..(my + mh + 8) {
            for px in (lx + 1)..(lx + 6) {
                cv.pclear(px, py, p.bg);
            }
        }
    }

    let cy = my + 61;
    let pac_x = 98;
    let ghost_x = 46;

    // Scrolling golden pellets ahead of Pac-Man (moving left into Pac-Man's mouth!).
    let scroll = if playing { (step as i32 * 3) % 16 } else { 0 };
    let mut px_dot = pac_x + 20 - scroll;
    let mut dot_idx = 0;
    while px_dot < mx + mw - 12 {
        if px_dot > pac_x + 12 {
            // Every 4th pellet is a pulsing big Power Pellet!
            let is_power = dot_idx == 2;
            if is_power {
                let pulse = if playing && (step % 4) < 2 { 5.0 } else { 4.0 };
                draw_filled_ellipse(
                    cv,
                    px_dot,
                    cy,
                    pulse,
                    pulse,
                    if playing && (step % 4) < 2 {
                        power_hi
                    } else {
                        pellet_col
                    },
                    Some(p.outline),
                );
            } else {
                cv.fill_rect(px_dot - 2, cy - 2, 5, 5, p.outline);
                cv.fill_rect(px_dot - 1, cy - 1, 3, 3, pellet_col);
                cv.pset(px_dot - 1, cy - 1, power_hi);
            }
        }
        px_dot += 16;
        dot_idx += 1;
    }

    // 1. Classic Red Ghost (Blinky) chasing Pac-Man on the left!
    let ghost_bob = if playing {
        match step % 4 {
            0 | 2 => 0,
            1 => -2,
            _ => 1,
        }
    } else {
        0
    };
    let gcy = cy + ghost_bob;
    let gr = 14i32;
    let skirt_phase = if playing { (step % 2) as i32 } else { 0 };

    // Ghost dome + body + animated wavy 3-bump skirt.
    for py in (gcy - gr - 2)..=(gcy + gr + 4) {
        for px in (ghost_x - gr - 2)..=(ghost_x + gr + 2) {
            let dx = px - ghost_x;
            let dy = py - gcy;
            let inside = if dy <= 0 {
                (dx * dx + dy * dy) <= gr * gr
            } else if dx.abs() <= gr {
                // Wavy bottom skirt
                let wave = (((dx + gr + skirt_phase * 4) / 4) & 1) * 3;
                dy <= gr - 1 + wave
            } else {
                false
            };
            let in_outline = if dy <= 0 {
                (dx * dx + dy * dy) <= (gr + 2) * (gr + 2)
            } else if dx.abs() <= gr + 2 {
                let wave = (((dx + gr + skirt_phase * 4) / 4) & 1) * 3;
                dy <= gr + 1 + wave
            } else {
                false
            };
            if inside {
                let col = if dx < -4 && dy < -3 {
                    ghost_hi
                } else if dx > 6 || dy > gr - 3 {
                    dither_pick(px, py, ghost_main, ghost_lo, 2)
                } else {
                    ghost_main
                };
                cv.pset(px, py, col);
            } else if in_outline {
                cv.pset(px, py, p.outline);
            }
        }
    }
    // Ghost expressive eyes looking right toward Pac-Man.
    for ex in [ghost_x - 4, ghost_x + 5] {
        draw_filled_ellipse(cv, ex, gcy - 3, 3.5, 4.5, eye_white, None);
        cv.fill_rect(ex, gcy - 4, 3, 3, pupil_blue);
    }

    // 2. Classic Yellow Chomping Pac-Man!
    let pac_r = 17i32;
    let mouth_deg: f32 = if playing {
        match step % 6 {
            0 => 42.0,
            1 => 28.0,
            2 => 10.0,
            3 => 4.0,
            4 => 18.0,
            _ => 34.0,
        }
    } else {
        26.0
    };
    let mouth_rad = mouth_deg.to_radians();

    for py in (cy - pac_r - 2)..=(cy + pac_r + 2) {
        for px in (pac_x - pac_r - 2)..=(pac_x + pac_r + 2) {
            let dx = (px - pac_x) as f32;
            let dy = (py - cy) as f32;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > pac_r as f32 + 2.0 {
                continue;
            }
            let ang = dy.atan2(dx).abs(); // 0 is facing right (+X)
            let in_mouth = ang < mouth_rad && dist > 1.5;
            if in_mouth {
                continue;
            }
            let near_mouth_edge =
                dist <= pac_r as f32 + 1.5 && (ang - mouth_rad).abs() < 0.13 && dist > 1.5;
            if dist > pac_r as f32 || near_mouth_edge {
                cv.pset(px, py, p.outline);
            } else {
                let col = if dx < -3.0 && dy < -3.0 {
                    pac_hi
                } else if dy > 8.0 {
                    dither_pick(px, py, pac_main, pac_lo, 2)
                } else {
                    pac_main
                };
                cv.pset(px, py, col);
            }
        }
    }
    // Cute arcade Pac-Man eye!
    cv.fill_rect(pac_x + 1, cy - 10, 3, 4, p.outline);
    cv.pset(pac_x + 2, cy - 9, screen_sparkle());
}

/// Render the `192 × 112` logical 16-bit pixel-art deck canvas for `style`, `theme`, `step`, and `playing`.
pub fn render_pixel_deck_canvas(
    style: DeckStyle,
    theme: ThemePreset,
    step: u32,
    playing: bool,
) -> LogicalCanvas {
    let p = PixelPalette::from_theme(theme);
    let mut cv = LogicalCanvas::new(p.bg);

    match style {
        DeckStyle::BiliTv => render_bili_tv(&mut cv, &p, step, playing),
        DeckStyle::FallGuy => render_fall_guy(&mut cv, &p, step, playing),
        DeckStyle::PacMan => render_pac_man(&mut cv, &p, step, playing),
        DeckStyle::Vinyl => render_vinyl(&mut cv, &p, step, playing),
        DeckStyle::Cassette => render_cassette(&mut cv, &p, step, playing),
        DeckStyle::Cd => render_cd(&mut cv, &p, step, playing),
    }

    if playing {
        let bob1 = ((step >> 1) % 6) as i32;
        let bob2 = (((step + 6) >> 1) % 6) as i32;
        cv.draw_note_sprite(10, 26 - bob1, p.accent, p.outline);
        cv.draw_note_sprite(LOGICAL_W as i32 - 16, 74 - bob2, p.alt_hi, p.outline);
    } else {
        cv.draw_bevel_box(
            (6, LOGICAL_H as i32 - 15, 29, 11),
            (p.well, p.chassis_hi, p.outline, p.outline),
        );
        cv.draw_pixel_text(10, LOGICAL_H as i32 - 12, "PAUSE", p.warm);
    }

    cv
}

/// Render the `768 × 448` (`4×` integer nearest-neighbor upscaled) RGB24 buffer for tests.
#[allow(dead_code)]
pub fn render_pixel_deck_kitty_rgb24(
    style: DeckStyle,
    theme: ThemePreset,
    step: u32,
    playing: bool,
) -> Vec<u8> {
    let cv = render_pixel_deck_canvas(style, theme, step, playing);
    cv.upscale_nearest_rgb24(KITTY_PIXEL_SCALE)
}

/// Self-contained UI icons rendered as crisp RGBA32 pixel graphics in Kitty
/// (zero dependency on Nerd Font or user-selected terminal fonts).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UiIcon {
    Home,
    Search,
    Library,
    Settings,
    VolumeHigh,
    VolumeLow,
    VolumeMute,
    QueueList,
}

/// Render a crisp `18 × 18` built-in UI icon (3× nearest-neighbor upscaled to `54 × 54` RGBA32
/// with transparent background) tinted with `fg`.
pub fn render_ui_icon_kitty_rgba32(icon: UiIcon, fg: [u8; 3]) -> (u32, u32, Vec<u8>) {
    const W: usize = 18;
    const H: usize = 18;
    const SCALE: usize = 3;
    let grid: [&str; H] = match icon {
        UiIcon::Home => [
            ".................. ",
            "........##........",
            ".......####.......",
            "......######......",
            ".....###..###.....",
            "....###....###....",
            "...###......###...",
            "..###........###..",
            ".##..########..##.",
            ".....##....##.....",
            ".....##....##.....",
            ".....##.##.##.....",
            ".....##.##.##.....",
            ".....##.##.##.....",
            ".....##.##.##.....",
            ".....########.....",
            "..................",
            "..................",
        ],
        UiIcon::Search => [
            "..................",
            "......######......",
            "....##########....",
            "...###......###...",
            "..###........###..",
            "..##..........##..",
            "..##..........##..",
            "..##..........##..",
            "..###........###..",
            "...###......###...",
            "....##########....",
            "......#####.###...",
            "............####..",
            ".............####.",
            "..............###.",
            "...............##.",
            "..................",
            "..................",
        ],
        UiIcon::Library => [
            "..................",
            ".......##########.",
            ".......##########.",
            ".......##......##.",
            ".......##......##.",
            ".......##......##.",
            ".......##......##.",
            ".......##......##.",
            ".......##......##.",
            ".......##......##.",
            ".....####....####.",
            "....#####...#####.",
            "....#####...#####.",
            ".....###.....###..",
            "..................",
            "..##############..",
            "..................",
            "..................",
        ],
        UiIcon::Settings => [
            "..................",
            "........##........",
            ".......####.......",
            "...##..####..##...",
            "..####.####.####..",
            "...############...",
            "....###....###....",
            "..####......####..",
            ".#####......#####.",
            ".#####......#####.",
            "..####......####..",
            "....###....###....",
            "...############...",
            "..####.####.####..",
            "...##..####..##...",
            ".......####.......",
            "........##........",
            "..................",
        ],
        UiIcon::VolumeHigh => [
            "..................",
            "..................",
            "........##........",
            ".......###...##...",
            "......####....##..",
            ".....#####.##..##.",
            "..########..##.##.",
            "..########..##.##.",
            "..########..##.##.",
            "..########..##.##.",
            "..########..##.##.",
            ".....#####.##..##.",
            "......####....##..",
            ".......###...##...",
            "........##........",
            "..................",
            "..................",
            "..................",
        ],
        UiIcon::VolumeLow => [
            "..................",
            "..................",
            "........##........",
            ".......###........",
            "......####........",
            ".....#####..##....",
            "..########...##...",
            "..########...##...",
            "..########...##...",
            "..########...##...",
            "..########...##...",
            ".....#####..##....",
            "......####........",
            ".......###........",
            "........##........",
            "..................",
            "..................",
            "..................",
        ],
        UiIcon::VolumeMute => [
            "..................",
            "..................",
            ".......##.........",
            "......###.........",
            ".....####.........",
            "....#####..##..##.",
            ".########...####..",
            ".########....##...",
            ".########....##...",
            ".########...####..",
            ".########..##..##.",
            "....#####.........",
            ".....####.........",
            "......###.........",
            ".......##.........",
            "..................",
            "..................",
            "..................",
        ],
        UiIcon::QueueList => [
            "..................",
            "..................",
            "..##..............",
            "..###....########.",
            "..####...########.",
            "..#####...........",
            "..####............",
            "..###.............",
            "..##..............",
            "..###############.",
            "..###############.",
            "..................",
            "..................",
            "..###############.",
            "..###############.",
            "..................",
            "..................",
            "..................",
        ],
    };

    let out_w = W * SCALE;
    let out_h = H * SCALE;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for (ly, row) in grid.iter().enumerate() {
        for (lx, ch) in row.chars().take(W).enumerate() {
            if ch != '#' {
                continue;
            }
            for sy in 0..SCALE {
                let py = ly * SCALE + sy;
                for sx in 0..SCALE {
                    let px = lx * SCALE + sx;
                    let idx = (py * out_w + px) * 4;
                    rgba[idx] = fg[0];
                    rgba[idx + 1] = fg[1];
                    rgba[idx + 2] = fg[2];
                    rgba[idx + 3] = 255;
                }
            }
        }
    }
    (out_w as u32, out_h as u32, rgba)
}

/// Render one of the 5 built-in `18 × 18` pixel-art avatars (4× upscaled to `72 × 72` RGBA32)
/// for the Personal Center account card, tinted with the active theme colors.
pub fn render_pixel_avatar_kitty_rgba32(
    style: AvatarStyle,
    theme: ThemePreset,
) -> (u32, u32, Vec<u8>) {
    const W: usize = 18;
    const H: usize = 18;
    const SCALE: usize = 4;
    let grid: [&str; H] = match style {
        AvatarStyle::Headphone => [
            "..................",
            ".....CCCCCCCC.....",
            "...CC........CC...",
            "..CC..........CC..",
            "..C............C..",
            ".PC............CP.",
            ".PP...PP..PP...PP.",
            ".PP...PP..PP...PP.",
            ".PP............PP.",
            ".PP............PP.",
            ".PP..P......P..PP.",
            ".PP...PP..PP...PP.",
            "..P....PPPP....P..",
            "..................",
            ".....PPPPPPPP.....",
            "..................",
            "..................",
            "..................",
        ],
        AvatarStyle::CyberCat => [
            "..................",
            "..PP..........PP..",
            "..PPP........PPP..",
            "..PPPPCCCCCCPPPP..",
            "..PCCCCCCCCCCCCP..",
            "..PC..........CP..",
            ".CPC..YY..YY..CPC.",
            ".CPC..YY..YY..CPC.",
            ".CPC..........CPC.",
            ".CPC....PP....CPC.",
            "..PC..P.PP.P..CP..",
            "..PC...PPPP...CP..",
            "...CC........CC...",
            "....CCCCCCCCCC....",
            "......PPPPPP......",
            "..................",
            "..................",
            "..................",
        ],
        AvatarStyle::PixelGhost => [
            "..................",
            ".......YYYY.......",
            "......Y.YY.Y......",
            "......YYYYYY......",
            ".....PPPPPPPP.....",
            "...PPPPPPPPPPPP...",
            "..PPPPPPPPPPPPPP..",
            "..PPPCCPPPPCCPPP..",
            "..PPCCCPPPCCCPPP..",
            "..PPCCCPPPCCCPPP..",
            "..PPPPPPPPPPPPPP..",
            "..PPPPPPPPPPPPPP..",
            "..PPPPPPPPPPPPPP..",
            "..PP.PPP..PPP.PP..",
            "..P..PP....PP..P..",
            "..................",
            "..................",
            "..................",
        ],
        AvatarStyle::RetroRobot => [
            "..................",
            "........YY........",
            "........CC........",
            "....CCCCCCCCCC....",
            "...CCCCCCCCCCCC...",
            "..CC..........CC..",
            ".PCC..PP..PP..CCP.",
            ".PCC..PP..PP..CCP.",
            ".PCC..........CCP.",
            ".PCC..........CCP.",
            ".PCC..YYYYYY..CCP.",
            "..CC..........CC..",
            "...CCCCCCCCCCCC...",
            "......CC..CC......",
            "....PPPPPPPPPP....",
            "..................",
            "..................",
            "..................",
        ],
        AvatarStyle::VinylDisc => [
            "..................",
            ".....CCCCCCCC.....",
            "...CCPPPPPPPPCC...",
            "..CPPPPPPPPPPPPC..",
            "..CPPCCCCCCCCPPC..",
            ".CPPC........CPPC.",
            ".CPPC..YYYY..CPPC.",
            ".CPPC.YYYYYY.CPPC.",
            ".CPPC.YY..YY.CPPC.",
            ".CPPC.YY..YY.CPPC.",
            ".CPPC.YYYYYY.CPPC.",
            ".CPPC..YYYY..CPPC.",
            ".CPPC........CPPC.",
            "..CPPCCCCCCCCPPC..",
            "..CPPPPPPPPPPPPC..",
            "...CCPPPPPPPPCC...",
            ".....CCCCCCCC.....",
            "..................",
        ],
    };

    let p = PixelPalette::from_theme(theme);
    let band = p.alt_hi; // crisp cyan/secondary
    let face = p.accent; // vibrant mauve/accent
    let warm = p.warm;   // warm gold highlight

    let out_w = W * SCALE;
    let out_h = H * SCALE;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for (ly, row) in grid.iter().enumerate() {
        for (lx, ch) in row.chars().take(W).enumerate() {
            let color = match ch {
                'C' => Some(band),
                'P' => Some(face),
                'Y' => Some(warm),
                _ => None,
            };
            let Some([r, g, b]) = color else {
                continue;
            };
            for sy in 0..SCALE {
                let py = ly * SCALE + sy;
                for sx in 0..SCALE {
                    let px = lx * SCALE + sx;
                    let idx = (py * out_w + px) * 4;
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }
    (out_w as u32, out_h as u32, rgba)
}

/// Render a crisp `18 × 18` logical pixel-art BiliTv mini-logo (4× nearest-neighbor upscaled to
/// `72 × 72` RGBA32 with transparent background) for the top-left `BILI MUSIC` brand slot in Kitty.
pub fn render_bili_tv_logo_kitty_rgba32(theme: ThemePreset) -> (u32, u32, Vec<u8>) {
    const W: usize = 18;
    const H: usize = 18;
    const SCALE: usize = 4;
    const GRID: [&str; H] = [
        "...YY........YY...",
        "...YY........YY...",
        ".....P......P.....",
        "......P....P......",
        "..OOOOOOOOOOOOOO..",
        ".OHHHHHHHHHHHHHHO.",
        ".OPOOOOOOOOOOOOPO.",
        ".OPOWWWWWWWWWWOPO.",
        ".OPOWWOOWWOOWWOPO.",
        ".OPOWOOWWWWOOWOPO.",
        ".OPOWBBWOOOWBBOPO.",
        ".OPOWWWWOOOWWWOPO.",
        ".OPOOOOOOOOOOOOPO.",
        ".OPPPPPPPPPPPPGPO.",
        ".OLLOOOOOOOOOOLLO.",
        "..OOOOOOOOOOOOOO..",
        "....OOO....OOO....",
        "....OOO....OOO....",
    ];

    let p = PixelPalette::from_theme(theme);
    let body = p.accent;
    let body_hi = p.accent_hi;
    let body_lo = p.accent_lo;
    let screen = [242, 246, 255];
    let blush = [255, 148, 178];
    let tip = p.warm;
    let led = p.led_on;
    let out = p.outline;

    let out_w = W * SCALE;
    let out_h = H * SCALE;
    let mut rgba = vec![0u8; out_w * out_h * 4];

    for (ly, row) in GRID.iter().enumerate() {
        for (lx, ch) in row.chars().enumerate() {
            let color = match ch {
                'O' => Some(out),
                'P' => Some(body),
                'H' => Some(body_hi),
                'L' => Some(body_lo),
                'W' => Some(screen),
                'B' => Some(blush),
                'Y' => Some(tip),
                'G' => Some(led),
                _ => None,
            };
            let Some([r, g, b]) = color else {
                continue;
            };
            for sy in 0..SCALE {
                let py = ly * SCALE + sy;
                for sx in 0..SCALE {
                    let px = lx * SCALE + sx;
                    let idx = (py * out_w + px) * 4;
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    (out_w as u32, out_h as u32, rgba)
}

/// Render the `768 × 448` (`4×` integer nearest-neighbor upscaled) RGBA32 buffer with transparent
/// background for Kitty Graphics Protocol (`f=32`) so it blends seamlessly with every theme.
pub fn render_pixel_deck_kitty_rgba32(
    style: DeckStyle,
    theme: ThemePreset,
    step: u32,
    playing: bool,
) -> Vec<u8> {
    let cv = render_pixel_deck_canvas(style, theme, step, playing);
    cv.upscale_nearest_rgba32(KITTY_PIXEL_SCALE)
}

/// Fallback renderer for non-Kitty terminals: nearest-neighbor samples the `192 × 112` pixel canvas
/// onto TrueColor `▀` half-blocks inside `area`.
pub fn render_pixel_deck_halfblock(
    style: DeckStyle,
    theme: ThemePreset,
    step: u32,
    playing: bool,
    area: Rect,
    buf: &mut Buffer,
) {
    if area.width < 4 || area.height < 2 {
        return;
    }
    let cv = render_pixel_deck_canvas(style, theme, step, playing);
    let cols = area.width as usize;
    let sub_rows = area.height as usize * 2;
    for row in 0..area.height as usize {
        let top_ly = ((row * 2) * LOGICAL_H) / sub_rows;
        let bot_ly = ((row * 2 + 1) * LOGICAL_H) / sub_rows;
        for col in 0..cols {
            let lx = (col * LOGICAL_W) / cols;
            let top = cv.pget(lx, top_ly);
            let bot = cv.pget(lx, bot_ly);
            let cell = &mut buf[(area.x + col as u16, area.y + row as u16)];
            cell.set_char('▀')
                .set_fg(Color::Rgb(top[0], top[1], top[2]))
                .set_bg(Color::Rgb(bot[0], bot[1], bot[2]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visualizer::theme_colors;

    #[test]
    fn pixel_palette_bg_matches_tui_theme_surface_for_zero_seam() {
        for theme in [
            ThemePreset::AppleRose,
            ThemePreset::CatppuccinMocha,
            ThemePreset::Nord,
            ThemePreset::Gruvbox,
            ThemePreset::CyberNeon,
        ] {
            let p = PixelPalette::from_theme(theme);
            let tc = theme_colors(theme);
            assert_eq!(
                Color::Rgb(p.bg[0], p.bg[1], p.bg[2]),
                tc.surface,
                "PixelPalette bg must match ThemeColors.surface for {theme:?}"
            );
        }
    }

    #[test]
    fn all_three_pixel_decks_render_crisp_nearest_neighbor_rgb24_and_animate_when_playing() {
        for style in DeckStyle::ALL {
            let frame0 = render_pixel_deck_kitty_rgb24(style, ThemePreset::CyberNeon, 0, true);
            let frame1 = render_pixel_deck_kitty_rgb24(style, ThemePreset::CyberNeon, 1, true);
            let paused = render_pixel_deck_kitty_rgb24(style, ThemePreset::CyberNeon, 0, false);

            let expected_len = (KITTY_OUT_W * KITTY_OUT_H * 3) as usize;
            assert_eq!(frame0.len(), expected_len);
            assert_eq!(frame1.len(), expected_len);
            assert_eq!(paused.len(), expected_len);

            // Stepping while playing must change pixels (rotation + floating notes).
            assert_ne!(frame0, frame1, "{style:?} should animate across steps");
            // Playing vs paused must differ (tonearm parked / PAUSE badge / tape glint / LEDs).
            assert_ne!(frame0, paused, "{style:?} playing and paused frames must differ");

            // Verify 4x4 nearest-neighbor block integrity (no blurry intermediate pixels inside a 4x4 block).
            let stride = KITTY_OUT_W as usize * 3;
            let sample_bx = 96 * KITTY_PIXEL_SCALE;
            let sample_by = 56 * KITTY_PIXEL_SCALE;
            let base_idx = sample_by * stride + sample_bx * 3;
            let base_rgb = &frame0[base_idx..base_idx + 3];
            for dy in 0..KITTY_PIXEL_SCALE {
                for dx in 0..KITTY_PIXEL_SCALE {
                    let idx = (sample_by + dy) * stride + (sample_bx + dx) * 3;
                    assert_eq!(&frame0[idx..idx + 3], base_rgb);
                }
            }
        }
    }

    #[test]
    fn bili_tv_mini_logo_renders_crisp_rgba32_with_transparent_corners() {
        let (w, h, rgba) = render_bili_tv_logo_kitty_rgba32(ThemePreset::AppleRose);
        assert_eq!((w, h), (72, 72));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        // Top-left corner must be transparent; center screen must be opaque.
        assert_eq!(rgba[3], 0);
        let center_idx = ((36 * w + 36) * 4) as usize;
        assert_eq!(rgba[center_idx + 3], 255);
    }

    #[test]
    fn ui_icons_render_crisp_rgba32_without_font_dependency() {
        for icon in [
            UiIcon::Home,
            UiIcon::Search,
            UiIcon::Library,
            UiIcon::Settings,
            UiIcon::VolumeHigh,
            UiIcon::VolumeLow,
            UiIcon::VolumeMute,
            UiIcon::QueueList,
        ] {
            let (w, h, rgba) = render_ui_icon_kitty_rgba32(icon, [255, 100, 140]);
            assert_eq!((w, h), (54, 54));
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 255));
            assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 0));
        }

        for style in AvatarStyle::ALL {
            let (w, h, rgba) = render_pixel_avatar_kitty_rgba32(style, ThemePreset::CatppuccinMocha);
            assert_eq!((w, h), (72, 72));
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 255));
        }
    }
}

use std::f32::consts::{PI, TAU};

use bilimusic_core::models::{DeckStyle, ThemePreset};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// Logical 16-bit handheld/indie-game canvas dimensions (12:7 aspect ratio).
pub const LOGICAL_W: usize = 192;
pub const LOGICAL_H: usize = 112;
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
}

impl LogicalCanvas {
    pub fn new(bg: Rgb) -> Self {
        Self {
            pixels: vec![bg; LOGICAL_W * LOGICAL_H],
        }
    }

    #[inline]
    pub fn pset(&mut self, x: i32, y: i32, col: Rgb) {
        if x >= 0 && (x as usize) < LOGICAL_W && y >= 0 && (y as usize) < LOGICAL_H {
            self.pixels[y as usize * LOGICAL_W + x as usize] = col;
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

fn render_vinyl(cv: &mut LogicalCanvas, p: &PixelPalette, step: u32, playing: bool) {
    let (bx, by, bw, bh) = (26, 6, 140, 100);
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
    let (bx, by, bw, bh) = (22, 10, 148, 92);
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
    let (bx, by, bw, bh) = (38, 5, 116, 102);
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

/// Render the `768 × 448` (`4×` integer nearest-neighbor upscaled) RGB24 buffer for Kitty Graphics Protocol.
pub fn render_pixel_deck_kitty_rgb24(
    style: DeckStyle,
    theme: ThemePreset,
    step: u32,
    playing: bool,
) -> Vec<u8> {
    let cv = render_pixel_deck_canvas(style, theme, step, playing);
    cv.upscale_nearest_rgb24(KITTY_PIXEL_SCALE)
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
}

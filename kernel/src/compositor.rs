//! Cognyx OS v0.4.0 — Double-Buffered 32-bit ARGB Software Compositor
//!
//! Inspired by Windsurf's sleek AI-native dark UI, macOS frosted glassmorphism,
//! and Hyprland/Cosmic Aurora aesthetics.

use alloc::vec;
use alloc::vec::Vec;
use font8x8::{UnicodeFonts, BASIC_FONTS};

use crate::fb;

/// Pack 8-bit RGB into 0x00RRGGBB.
#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Linearly interpolate between two 0x00RRGGBB colors (t in 0..=255).
#[inline]
pub fn lerp_color(c1: u32, c2: u32, t: u8) -> u32 {
    let inv = 255u32 - t as u32;
    let tu = t as u32;
    let r = ((((c1 >> 16) & 0xFF) * inv + ((c2 >> 16) & 0xFF) * tu) + 127) / 255;
    let g = ((((c1 >> 8) & 0xFF) * inv + ((c2 >> 8) & 0xFF) * tu) + 127) / 255;
    let b = (((c1 & 0xFF) * inv + (c2 & 0xFF) * tu) + 127) / 255;
    (r << 16) | (g << 8) | b
}

/// Alpha-blend foreground 0x00RRGGBB over background 0x00RRGGBB (alpha 0..=255).
#[inline]
pub fn blend(bg: u32, fg: u32, alpha: u8) -> u32 {
    if alpha == 255 {
        return fg;
    }
    if alpha == 0 {
        return bg;
    }
    let a = alpha as u32;
    let inv = 255u32 - a;
    let rb = (((fg & 0x00FF_00FF) * a + (bg & 0x00FF_00FF) * inv) >> 8) & 0x00FF_00FF;
    let g = (((fg & 0x0000_FF00) * a + (bg & 0x0000_FF00) * inv) >> 8) & 0x0000_FF00;
    rb | g
}

/// Cubic ease-out: t in 0.0..=1.0 -> smooth decelerating curve.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = if t < 0.0 {
        0.0
    } else if t > 1.0 {
        1.0
    } else {
        t
    };
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Color palette constants (Windsurf + macOS Dark + Hyprland Aurora)
pub mod theme {
    use super::rgb;

    pub const SPACE_BASE: u32 = rgb(7, 11, 20);
    pub const TEAL: u32 = rgb(6, 182, 212);
    pub const CYAN: u32 = rgb(56, 189, 248);
    pub const SKY: u32 = rgb(14, 165, 233);
    pub const VIOLET: u32 = rgb(124, 58, 237);
    pub const PURPLE: u32 = rgb(167, 139, 250);
    pub const EMERALD: u32 = rgb(16, 185, 129);
    pub const GREEN: u32 = rgb(52, 211, 153);
    pub const AMBER: u32 = rgb(251, 191, 36);
    pub const ROSE: u32 = rgb(251, 113, 133);

    pub const GLASS_BG: u32 = rgb(11, 18, 34);
    pub const GLASS_ELEVATED: u32 = rgb(17, 27, 49);
    pub const GLASS_DARK: u32 = rgb(8, 13, 25);
    pub const TOPBAR_BG: u32 = rgb(8, 14, 28);
    pub const DOCK_BG: u32 = rgb(13, 22, 42);

    pub const BORDER_SUBTLE: u32 = rgb(51, 65, 85);
    pub const BORDER_LIGHT: u32 = rgb(148, 163, 184);

    pub const TEXT_BRIGHT: u32 = rgb(241, 245, 249);
    pub const TEXT_BODY: u32 = rgb(203, 213, 225);
    pub const TEXT_MUTED: u32 = rgb(148, 163, 184);
    pub const TEXT_DIM: u32 = rgb(100, 116, 139);

    pub const TRAFFIC_RED: u32 = rgb(255, 95, 86);
    pub const TRAFFIC_YELLOW: u32 = rgb(255, 189, 46);
    pub const TRAFFIC_GREEN: u32 = rgb(39, 201, 63);
}

pub struct Compositor {
    pub width: usize,
    pub height: usize,
    pub backbuffer: Vec<u32>,
    wallpaper: Vec<u32>,
}

impl Compositor {
    pub fn new(width: usize, height: usize) -> Self {
        let len = width * height;
        let backbuffer = vec![theme::SPACE_BASE; len];
        let mut wallpaper = vec![theme::SPACE_BASE; len];
        render_aurora_wallpaper(&mut wallpaper, width, height);
        Self {
            width,
            height,
            backbuffer,
            wallpaper,
        }
    }

    /// Copy the pre-rendered procedural Aurora Mesh Wallpaper into the backbuffer in one fast memcpy.
    #[inline]
    pub fn clear_with_wallpaper(&mut self) {
        self.backbuffer.copy_from_slice(&self.wallpaper);
    }

    /// Present the completed backbuffer to the hardware linear framebuffer in one clean pass.
    #[inline]
    pub fn present(&self) {
        fb::blit_rgb32(&self.backbuffer, self.width, self.height);
    }

    #[inline]
    pub fn put_pixel(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height {
            self.backbuffer[y as usize * self.width + x as usize] = color;
        }
    }

    #[inline]
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: u32, alpha: u8) {
        if alpha == 0 {
            return;
        }
        if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height {
            let idx = y as usize * self.width + x as usize;
            if alpha == 255 {
                self.backbuffer[idx] = color;
            } else {
                self.backbuffer[idx] = blend(self.backbuffer[idx], color, alpha);
            }
        }
    }

    pub fn fill_rect_alpha(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, alpha: u8) {
        if w <= 0 || h <= 0 || alpha == 0 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x + w).min(self.width as i32).max(0) as usize;
        let y1 = (y + h).min(self.height as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if alpha == 255 {
            for py in y0..y1 {
                let row = py * self.width;
                self.backbuffer[row + x0..row + x1].fill(color);
            }
        } else {
            for py in y0..y1 {
                let row = py * self.width;
                for px in x0..x1 {
                    let idx = row + px;
                    self.backbuffer[idx] = blend(self.backbuffer[idx], color, alpha);
                }
            }
        }
    }

    /// Rounded rectangle with smooth alpha blending (supports frosted glassmorphism).
    pub fn fill_rounded_rect_alpha(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        color: u32,
        alpha: u8,
    ) {
        if w <= 0 || h <= 0 || alpha == 0 {
            return;
        }
        let r = radius.max(0).min(w / 2).min(h / 2);
        if r == 0 {
            self.fill_rect_alpha(x, y, w, h, color, alpha);
            return;
        }

        // Fast middle band (no corner checks needed!)
        if h > 2 * r {
            self.fill_rect_alpha(x, y + r, w, h - 2 * r, color, alpha);
        }

        let r2 = r * r;
        let r_outer2 = (r + 1) * (r + 1);

        // Top and bottom rounded bands
        for dy in 0..r {
            // Distance from corner circle center along y
            let cy_dist = r - 1 - dy;
            let cy2 = cy_dist * cy_dist;

            // Find horizontal inset where circle starts
            let mut inset = 0i32;
            while inset < r {
                let cx_dist = r - 1 - inset;
                if cx_dist * cx_dist + cy2 <= r2 {
                    break;
                }
                inset += 1;
            }

            let top_y = y + dy;
            let bot_y = y + h - 1 - dy;

            // Solid interior span for this scanline
            let span_x = x + inset;
            let span_w = w - 2 * inset;
            if span_w > 0 {
                self.fill_rect_alpha(span_x, top_y, span_w, 1, color, alpha);
                self.fill_rect_alpha(span_x, bot_y, span_w, 1, color, alpha);
            }

            // 1px soft anti-aliased edge pixel on left and right corner
            if inset > 0 {
                let cx_dist = r - 1 - (inset - 1);
                let d2 = cx_dist * cx_dist + cy2;
                if d2 < r_outer2 {
                    let edge_a = ((alpha as i32) * (r_outer2 - d2) / (r_outer2 - r2).max(1))
                        .clamp(0, alpha as i32) as u8;
                    self.blend_pixel(x + inset - 1, top_y, color, edge_a);
                    self.blend_pixel(x + w - inset, top_y, color, edge_a);
                    self.blend_pixel(x + inset - 1, bot_y, color, edge_a);
                    self.blend_pixel(x + w - inset, bot_y, color, edge_a);
                }
            }
        }
    }

    /// Horizontally gradient-filled rounded rectangle (for progress bars, buttons, squircles).
    pub fn fill_rounded_rect_gradient_h(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        c_left: u32,
        c_right: u32,
        alpha: u8,
    ) {
        if w <= 0 || h <= 0 || alpha == 0 {
            return;
        }
        let r = radius.max(0).min(w / 2).min(h / 2);
        let r2 = r * r;
        let denom = (w - 1).max(1);

        for py in 0..h {
            let sy = y + py;
            if sy < 0 || sy as usize >= self.height {
                continue;
            }
            let inset = if py < r {
                let cy = r - 1 - py;
                let mut ins = 0;
                while ins < r && (r - 1 - ins) * (r - 1 - ins) + cy * cy > r2 {
                    ins += 1;
                }
                ins
            } else if py >= h - r {
                let cy = py - (h - r);
                let mut ins = 0;
                while ins < r && (r - 1 - ins) * (r - 1 - ins) + cy * cy > r2 {
                    ins += 1;
                }
                ins
            } else {
                0
            };

            let x_start = inset;
            let x_end = w - inset;
            for px in x_start..x_end {
                let t = ((px * 255) / denom).clamp(0, 255) as u8;
                let col = lerp_color(c_left, c_right, t);
                self.blend_pixel(x + px, sy, col, alpha);
            }
        }
    }

    /// Crisp 1px rounded rectangle border.
    pub fn draw_rounded_border(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        color: u32,
        alpha: u8,
    ) {
        if w <= 2 || h <= 2 || alpha == 0 {
            return;
        }
        let r = radius.max(0).min(w / 2).min(h / 2);

        // Straight edges
        self.fill_rect_alpha(x + r, y, w - 2 * r, 1, color, alpha);
        self.fill_rect_alpha(x + r, y + h - 1, w - 2 * r, 1, color, alpha);
        self.fill_rect_alpha(x, y + r, 1, h - 2 * r, color, alpha);
        self.fill_rect_alpha(x + w - 1, y + r, 1, h - 2 * r, color, alpha);

        // Corner arcs
        let r2 = r * r;
        let inner2 = (r - 1).max(0) * (r - 1).max(0);
        for dy in 0..r {
            let cy = r - 1 - dy;
            for dx in 0..r {
                let cx = r - 1 - dx;
                let d2 = cx * cx + cy * cy;
                if d2 <= r2 && d2 >= inner2 {
                    self.blend_pixel(x + dx, y + dy, color, alpha);
                    self.blend_pixel(x + w - 1 - dx, y + dy, color, alpha);
                    self.blend_pixel(x + dx, y + h - 1 - dy, color, alpha);
                    self.blend_pixel(x + w - 1 - dx, y + h - 1 - dy, color, alpha);
                }
            }
        }
    }

    /// Hyprland/Windsurf-inspired glowing cyan-to-violet gradient border for focused windows.
    pub fn draw_glow_border(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, c1: u32, c2: u32) {
        // Subtle outer soft glow halo (2px)
        self.draw_rounded_border(x - 2, y - 2, w + 4, h + 4, radius + 2, c1, 28);
        self.draw_rounded_border(x - 1, y - 1, w + 2, h + 2, radius + 1, lerp_color(c1, c2, 96), 68);

        // Crisp 1px gradient inner border along top/bottom & left/right
        let r = radius.max(0).min(w / 2).min(h / 2);
        let denom_w = (w - 1).max(1);
        for px in r..(w - r) {
            let t = ((px * 255) / denom_w).clamp(0, 255) as u8;
            let col = lerp_color(c1, c2, t);
            self.blend_pixel(x + px, y, col, 230);
            self.blend_pixel(x + px, y + h - 1, lerp_color(c2, c1, t), 210);
        }
        let denom_h = (h - 1).max(1);
        for py in r..(h - r) {
            let t = ((py * 255) / denom_h).clamp(0, 255) as u8;
            self.blend_pixel(x, y + py, lerp_color(c1, c2, t), 220);
            self.blend_pixel(x + w - 1, y + py, lerp_color(c2, c1, t), 220);
        }
        // Corners
        let r2 = r * r;
        let inner2 = (r - 1).max(0) * (r - 1).max(0);
        for dy in 0..r {
            let cy = r - 1 - dy;
            for dx in 0..r {
                let cx = r - 1 - dx;
                let d2 = cx * cx + cy * cy;
                if d2 <= r2 && d2 >= inner2 {
                    self.blend_pixel(x + dx, y + dy, c1, 230);
                    self.blend_pixel(x + w - 1 - dx, y + dy, c2, 230);
                    self.blend_pixel(x + dx, y + h - 1 - dy, c2, 210);
                    self.blend_pixel(x + w - 1 - dx, y + h - 1 - dy, c1, 210);
                }
            }
        }
    }

    /// Multi-layered soft drop shadow so windows and the floating dock visibly float above the aurora.
    pub fn draw_soft_shadow(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32) {
        let shadow = rgb(2, 4, 10);
        self.fill_rounded_rect_alpha(x - 6, y + 8, w + 12, h + 10, radius + 6, shadow, 28);
        self.fill_rounded_rect_alpha(x - 3, y + 5, w + 6, h + 6, radius + 3, shadow, 48);
        self.fill_rounded_rect_alpha(x - 1, y + 2, w + 2, h + 3, radius + 1, shadow, 72);
    }

    /// Filled anti-aliased circle (traffic lights, active dots, status indicators).
    pub fn fill_circle_alpha(&mut self, cx: i32, cy: i32, radius: i32, color: u32, alpha: u8) {
        if radius <= 0 || alpha == 0 {
            return;
        }
        let r2 = radius * radius;
        let outer2 = (radius + 1) * (radius + 1);
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let d2 = dx * dx + dy * dy;
                if d2 <= r2 {
                    self.blend_pixel(cx + dx, cy + dy, color, alpha);
                } else if d2 < outer2 {
                    let a = ((alpha as i32) * (outer2 - d2) / (outer2 - r2).max(1)) as u8;
                    self.blend_pixel(cx + dx, cy + dy, color, a);
                }
            }
        }
    }

    /// Bresenham line with alpha blending (for sparklines and vector icons).
    pub fn draw_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u32, alpha: u8) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.blend_pixel(x0, y0, color, alpha);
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

    /// Crisp 8x8 transparent-background text rendering.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, color: u32) {
        let mut cx = x;
        for ch in text.chars() {
            if cx >= self.width as i32 {
                break;
            }
            if cx + 8 > 0 {
                let glyph = BASIC_FONTS.get(ch).unwrap_or([0; 8]);
                for (row, bits) in glyph.iter().enumerate() {
                    let py = y + row as i32;
                    if py < 0 || py as usize >= self.height {
                        continue;
                    }
                    let mut b = *bits;
                    let mut col = 0i32;
                    while b != 0 {
                        if (b & 1) != 0 {
                            self.put_pixel(cx + col, py, color);
                        }
                        b >>= 1;
                        col += 1;
                    }
                }
            }
            cx += 8;
        }
    }

    /// Clipped 8x8 text rendering that stops cleanly before max_x.
    pub fn draw_text_clipped(&mut self, x: i32, y: i32, max_x: i32, text: &str, color: u32) {
        let mut cx = x;
        for ch in text.chars() {
            if cx + 8 > max_x || cx >= self.width as i32 {
                break;
            }
            if cx + 8 > 0 {
                let glyph = BASIC_FONTS.get(ch).unwrap_or([0; 8]);
                for (row, bits) in glyph.iter().enumerate() {
                    let py = y + row as i32;
                    if py < 0 || py as usize >= self.height {
                        continue;
                    }
                    let mut b = *bits;
                    let mut col = 0i32;
                    while b != 0 {
                        if (b & 1) != 0 {
                            self.put_pixel(cx + col, py, color);
                        }
                        b >>= 1;
                        col += 1;
                    }
                }
            }
            cx += 8;
        }
    }

    /// Bold 2x scaled text (16x16 per glyph) for splash titles & headers.
    pub fn draw_text_2x(&mut self, x: i32, y: i32, text: &str, color: u32) {
        let mut cx = x;
        for ch in text.chars() {
            let glyph = BASIC_FONTS.get(ch).unwrap_or([0; 8]);
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..8 {
                    if (bits >> col) & 1 != 0 {
                        let px = cx + (col as i32) * 2;
                        let py = y + (row as i32) * 2;
                        self.put_pixel(px, py, color);
                        self.put_pixel(px + 1, py, color);
                        self.put_pixel(px, py + 1, color);
                        self.put_pixel(px + 1, py + 1, color);
                    }
                }
            }
            cx += 16;
        }
    }

    pub fn draw_text_centered(&mut self, center_x: i32, y: i32, text: &str, color: u32) {
        let tw = (text.chars().count() as i32) * 8;
        self.draw_text(center_x - tw / 2, y, text, color);
    }

    pub fn draw_text_2x_centered(&mut self, center_x: i32, y: i32, text: &str, color: u32) {
        let tw = (text.chars().count() as i32) * 16;
        self.draw_text_2x(center_x - tw / 2, y, text, color);
    }

    /// Crisp macOS-inspired arrow cursor with dark outline + subtle shadow.
    pub fn draw_cursor(&mut self, x: i32, y: i32) {
        // 12x17 classic pointer bitmap: 'B' = dark outline, 'W' = white fill, '.' = transparent
        const CURSOR: [&str; 17] = [
            "B...........",
            "BB..........",
            "BWB.........",
            "BWWB........",
            "BWWWB.......",
            "BWWWWB......",
            "BWWWWWB.....",
            "BWWWWWWB....",
            "BWWWWWWWB...",
            "BWWWWWWWWB..",
            "BWWWWWBBBB..",
            "BWWBWWB.....",
            "BWB.BWWB....",
            "BB..BWWB....",
            ".....BWWB...",
            ".....BWWB...",
            "......BB....",
        ];

        let shadow = rgb(2, 6, 16);
        let outline = rgb(10, 15, 28);
        let fill = rgb(248, 250, 252);

        for (ry, line) in CURSOR.iter().enumerate() {
            for (rx, ch) in line.bytes().enumerate() {
                if ch != b'.' {
                    self.blend_pixel(x + rx as i32 + 1, y + ry as i32 + 2, shadow, 95);
                }
            }
        }
        for (ry, line) in CURSOR.iter().enumerate() {
            for (rx, ch) in line.bytes().enumerate() {
                match ch {
                    b'B' => self.put_pixel(x + rx as i32, y + ry as i32, outline),
                    b'W' => self.put_pixel(x + rx as i32, y + ry as i32, fill),
                    _ => {}
                }
            }
        }
    }
}

/// Pre-render the procedural Aurora Mesh Wallpaper once at startup.
/// Deep midnight space base with layered radial Windsurf teal, deep cyan,
/// cosmic violet, and subtle emerald mesh glows + delicate dot grid & starlight.
fn render_aurora_wallpaper(buf: &mut [u32], width: usize, height: usize) {
    struct Blob {
        cx: i64,
        cy: i64,
        r2: i64,
        r: i32,
        g: i32,
        b: i32,
        strength: i32, // 0..255
    }

    let w = width as i64;
    let h = height as i64;

    let blobs = [
        // Windsurf Teal aurora wave (upper-left)
        Blob {
            cx: (w * 20) / 100,
            cy: (h * 22) / 100,
            r2: (w * w) / 4,
            r: 6,
            g: 182,
            b: 212,
            strength: 118,
        },
        // Cosmic Violet glow (lower-left / center-bottom)
        Blob {
            cx: (w * 34) / 100,
            cy: (h * 84) / 100,
            r2: (w * w) / 4,
            r: 124,
            g: 58,
            b: 237,
            strength: 112,
        },
        // Deep Cyan / Sky ribbon (mid-right)
        Blob {
            cx: (w * 82) / 100,
            cy: (h * 34) / 100,
            r2: (w * w) / 5,
            r: 14,
            g: 165,
            b: 233,
            strength: 108,
        },
        // Subtle Emerald aurora accent (upper-right)
        Blob {
            cx: (w * 66) / 100,
            cy: (h * 12) / 100,
            r2: (w * w) / 7,
            r: 16,
            g: 185,
            b: 129,
            strength: 78,
        },
        // Soft Indigo nebula wash (lower-right)
        Blob {
            cx: (w * 86) / 100,
            cy: (h * 86) / 100,
            r2: (w * w) / 5,
            r: 79,
            g: 70,
            b: 229,
            strength: 95,
        },
    ];

    for y in 0..height {
        let yi = y as i64;
        // Subtle vertical deep-space base gradient (#070B14 -> #0A1020)
        let base_r = 7 + ((y * 3) / height.max(1)) as i32;
        let base_g = 11 + ((y * 5) / height.max(1)) as i32;
        let base_b = 20 + ((y * 12) / height.max(1)) as i32;
        let row_off = y * width;

        for x in 0..width {
            let xi = x as i64;
            let mut r = base_r;
            let mut g = base_g;
            let mut b = base_b;

            for blob in &blobs {
                let dx = xi - blob.cx;
                let dy = yi - blob.cy;
                let d2 = dx * dx + dy * dy;
                if d2 < blob.r2 {
                    // Smooth quadratic falloff: ((r2 - d2) / r2)^2 in 0..255
                    let lin = ((blob.r2 - d2) * 255) / blob.r2;
                    let wgt = ((lin * lin) >> 8) as i32;
                    let atten = (wgt * blob.strength) >> 8;
                    r += (blob.r * atten) >> 8;
                    g += (blob.g * atten) >> 8;
                    b += (blob.b * atten) >> 8;
                }
            }

            // Very faint architectural dot grid (every 32px)
            if (x % 32 == 16) && (y % 32 == 16) {
                r += 11;
                g += 15;
                b += 22;
            }

            buf[row_off + x] = rgb(
                r.clamp(0, 255) as u8,
                g.clamp(0, 255) as u8,
                b.clamp(0, 255) as u8,
            );
        }
    }

    // Subtle deterministic starlight shimmer points
    let mut seed: u64 = 0x5EED_C064_1716_2026;
    for _ in 0..90 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let sx = ((seed >> 16) as usize) % width;
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let sy = ((seed >> 16) as usize) % height;
        let bright = ((seed >> 48) & 0x3F) as u8 + 30;
        let idx = sy * width + sx;
        buf[idx] = blend(buf[idx], rgb(224, 242, 254), bright);
    }
}

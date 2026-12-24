use bootloader_api::info::{FrameBuffer, FrameBufferInfo, PixelFormat};
use core::fmt;
use font8x8::{UnicodeFonts, BASIC_FONTS};
use spin::Mutex;

#[derive(Debug, Clone, Copy)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const BG: Color = Color { r: 10, g: 15, b: 28 };
    pub const HEADER_BG: Color = Color { r: 16, g: 28, b: 52 };
    pub const ACCENT: Color = Color { r: 56, g: 189, b: 248 };
    pub const TEXT: Color = Color { r: 226, g: 232, b: 240 };
    pub const MUTED: Color = Color { r: 148, g: 163, b: 184 };
    pub const GREEN: Color = Color { r: 74, g: 222, b: 128 };
    pub const AMBER: Color = Color { r: 251, g: 191, b: 36 };
    pub const RED: Color = Color { r: 248, g: 113, b: 113 };
    pub const PURPLE: Color = Color { r: 192, g: 132, b: 252 };
}

const CHAR_W: usize = 8;
const CHAR_H: usize = 8;
const LINE_H: usize = 12;
const PAD_X: usize = 14;
const HEADER_H: usize = 40;
const CONTENT_TOP: usize = HEADER_H + 10;

pub struct FramebufferConsole {
    buffer: &'static mut [u8],
    info: FrameBufferInfo,
    x: usize,
    y: usize,
    fg: Color,
    bg: Color,
}

impl FramebufferConsole {
    pub fn new(fb: &'static mut FrameBuffer) -> Self {
        let info = fb.info();
        let buffer = fb.buffer_mut();
        let mut console = Self {
            buffer,
            info,
            x: PAD_X,
            y: CONTENT_TOP,
            fg: Color::TEXT,
            bg: Color::BG,
        };
        console.clear_all();
        console.draw_header("COGNYX OS v0.4.0  |  x86_64 Kernel  |  Booting...");
        console
    }


    /// Ultra-fast single-pass blit from a 32-bit 0x00RRGGBB backbuffer to the linear framebuffer.
    pub fn blit_rgb32(&mut self, pixels: &[u32], width: usize, height: usize) {
        let copy_w = width.min(self.info.width);
        let copy_h = height.min(self.info.height);
        let bpp = self.info.bytes_per_pixel;
        let stride = self.info.stride;

        if bpp == 4 && matches!(self.info.pixel_format, PixelFormat::Bgr) {
            // Little-endian u32 0x00RRGGBB has bytes [B, G, R, 0] == PixelFormat::Bgr!
            if stride == width && copy_w == width {
                let byte_len = copy_w * copy_h * 4;
                if byte_len <= self.buffer.len() && copy_w * copy_h <= pixels.len() {
                    let src_bytes = unsafe {
                        core::slice::from_raw_parts(pixels.as_ptr() as *const u8, byte_len)
                    };
                    self.buffer[..byte_len].copy_from_slice(src_bytes);
                    return;
                }
            }
            for y in 0..copy_h {
                let dst_off = y * stride * 4;
                let row_bytes = copy_w * 4;
                let src_start = y * width;
                if dst_off + row_bytes <= self.buffer.len() && src_start + copy_w <= pixels.len() {
                    let src_bytes = unsafe {
                        core::slice::from_raw_parts(
                            pixels[src_start..].as_ptr() as *const u8,
                            row_bytes,
                        )
                    };
                    self.buffer[dst_off..dst_off + row_bytes].copy_from_slice(src_bytes);
                }
            }
            return;
        }

        // Generic fast path for RGB / 3-bpp / U8
        for y in 0..copy_h {
            let row_dst = y * stride * bpp;
            let row_src = y * width;
            for x in 0..copy_w {
                let p = pixels[row_src + x];
                let r = ((p >> 16) & 0xFF) as u8;
                let g = ((p >> 8) & 0xFF) as u8;
                let b = (p & 0xFF) as u8;
                let off = row_dst + x * bpp;
                if off + bpp <= self.buffer.len() {
                    match self.info.pixel_format {
                        PixelFormat::Rgb => {
                            self.buffer[off] = r;
                            if bpp >= 2 { self.buffer[off + 1] = g; }
                            if bpp >= 3 { self.buffer[off + 2] = b; }
                            if bpp >= 4 { self.buffer[off + 3] = 0; }
                        }
                        PixelFormat::Bgr => {
                            self.buffer[off] = b;
                            if bpp >= 2 { self.buffer[off + 1] = g; }
                            if bpp >= 3 { self.buffer[off + 2] = r; }
                            if bpp >= 4 { self.buffer[off + 3] = 0; }
                        }
                        _ => {
                            let gray = ((r as u16 + g as u16 + b as u16) / 3) as u8;
                            self.buffer[off] = gray;
                        }
                    }
                }
            }
        }
    }

    pub fn resolution(&self) -> (usize, usize) {
        (self.info.width, self.info.height)
    }

    #[inline]
    fn encode_pixel(&self, color: Color) -> [u8; 4] {
        match self.info.pixel_format {
            PixelFormat::Rgb => [color.r, color.g, color.b, 0],
            PixelFormat::Bgr => [color.b, color.g, color.r, 0],
            PixelFormat::U8 => {
                let gray = ((color.r as u16 + color.g as u16 + color.b as u16) / 3) as u8;
                [gray, gray, gray, 0]
            }
            _ => [color.r, color.g, color.b, 0],
        }
    }

    #[inline]
    fn write_pixel(&mut self, x: usize, y: usize, color: Color) {
        if x >= self.info.width || y >= self.info.height {
            return;
        }
        let pixel_offset = y * self.info.stride + x;
        let bpp = self.info.bytes_per_pixel;
        let byte_offset = pixel_offset * bpp;
        let bytes = self.encode_pixel(color);
        if byte_offset + bpp <= self.buffer.len() {
            self.buffer[byte_offset..byte_offset + bpp].copy_from_slice(&bytes[..bpp]);
        }
    }

    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Color) {
        let x_end = (x + w).min(self.info.width);
        let y_end = (y + h).min(self.info.height);
        let bpp = self.info.bytes_per_pixel;
        let bytes = self.encode_pixel(color);
        for py in y..y_end {
            let row_start = py * self.info.stride * bpp;
            for px in x..x_end {
                let off = row_start + px * bpp;
                if off + bpp <= self.buffer.len() {
                    self.buffer[off..off + bpp].copy_from_slice(&bytes[..bpp]);
                }
            }
        }
    }

    pub fn clear_all(&mut self) {
        self.fill_rect(0, 0, self.info.width, self.info.height, Color::BG);
        self.x = PAD_X;
        self.y = CONTENT_TOP;
    }

    pub fn clear_terminal(&mut self) {
        let h = self.info.height.saturating_sub(HEADER_H + 2);
        self.fill_rect(0, HEADER_H + 2, self.info.width, h, Color::BG);
        self.x = PAD_X;
        self.y = CONTENT_TOP;
    }

    pub fn draw_header(&mut self, title: &str) {
        self.fill_rect(0, 0, self.info.width, HEADER_H, Color::HEADER_BG);
        self.fill_rect(0, HEADER_H, self.info.width, 2, Color::ACCENT);

        self.fill_rect(PAD_X, 11, 18, 18, Color::ACCENT);
        self.fill_rect(PAD_X + 4, 15, 10, 10, Color::HEADER_BG);
        self.fill_rect(PAD_X + 7, 18, 4, 4, Color::GREEN);

        let mut cx = PAD_X + 28;
        let cy = 16;
        for ch in title.chars() {
            if cx + CHAR_W >= self.info.width.saturating_sub(PAD_X) {
                break;
            }
            self.draw_glyph(cx, cy, ch, Color::TEXT, Color::HEADER_BG);
            cx += CHAR_W;
        }
    }

    fn draw_glyph(&mut self, x: usize, y: usize, ch: char, fg: Color, bg: Color) {
        let glyph = BASIC_FONTS.get(ch).unwrap_or([0; 8]);
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..8 {
                let c = if (bits >> col) & 1 != 0 { fg } else { bg };
                self.write_pixel(x + col, y + row, c);
            }
        }
    }

    fn scroll_up(&mut self, lines: usize) {
        let dy = lines * LINE_H;
        let top = CONTENT_TOP;
        let bottom = self.info.height;
        if top + dy >= bottom {
            self.clear_terminal();
            return;
        }
        let row_bytes = self.info.stride * self.info.bytes_per_pixel;
        let src_start = (top + dy) * row_bytes;
        let src_end = bottom * row_bytes;
        let dst_start = top * row_bytes;
        if src_end <= self.buffer.len() && dst_start + (src_end - src_start) <= self.buffer.len() {
            self.buffer.copy_within(src_start..src_end, dst_start);
        }
        self.fill_rect(0, bottom - dy, self.info.width, dy, Color::BG);
        self.y = self.y.saturating_sub(dy).max(CONTENT_TOP);
    }

    fn newline(&mut self) {
        self.x = PAD_X;
        self.y += LINE_H;
        if self.y + LINE_H > self.info.height.saturating_sub(8) {
            self.scroll_up(1);
        }
    }

    pub fn write_char(&mut self, ch: char) {
        match ch {
            '\n' => self.newline(),
            '\r' => self.x = PAD_X,
            '\t' => {
                for _ in 0..4 {
                    self.write_char(' ');
                }
            }
            c => {
                if self.x + CHAR_W >= self.info.width.saturating_sub(PAD_X) {
                    self.newline();
                }
                self.draw_glyph(self.x, self.y, c, self.fg, self.bg);
                self.x += CHAR_W;
            }
        }
    }

    pub fn write_str_colored(&mut self, s: &str, color: Color) {
        let prev = self.fg;
        self.fg = color;
        for ch in s.chars() {
            self.write_char(ch);
        }
        self.fg = prev;
    }

    pub fn backspace(&mut self) {
        if self.x >= PAD_X + CHAR_W {
            self.x -= CHAR_W;
            self.fill_rect(self.x, self.y, CHAR_W, CHAR_H, Color::BG);
        }
    }
}

impl fmt::Write for FramebufferConsole {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for ch in s.chars() {
            self.write_char(ch);
        }
        Ok(())
    }
}

pub static CONSOLE: Mutex<Option<FramebufferConsole>> = Mutex::new(None);

pub fn init(fb: &'static mut FrameBuffer) -> (usize, usize) {
    let console = FramebufferConsole::new(fb);
    let res = console.resolution();
    *CONSOLE.lock() = Some(console);
    res
}

pub fn update_header(title: &str) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            c.draw_header(title);
        }
    });
}

pub fn clear() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            c.clear_terminal();
        }
    });
}

pub fn print_colored(color: Color, s: &str) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            c.write_str_colored(s, color);
        }
    });
}

pub fn _print(args: fmt::Arguments) {
    use core::fmt::Write;
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            let _ = c.write_fmt(args);
        }
    });
}

pub fn backspace() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            c.backspace();
        }
    });
}



pub fn blit_rgb32(pixels: &[u32], width: usize, height: usize) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            c.blit_rgb32(pixels, width, height);
        }
    });
}

pub fn resolution() -> (usize, usize) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref c) = *CONSOLE.lock() {
            c.resolution()
        } else {
            (0, 0)
        }
    })
}

pub fn fill_rect_global(x: usize, y: usize, w: usize, h: usize, color: Color) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            c.fill_rect(x, y, w, h, color);
        }
    });
}

pub fn draw_rect_outline_global(x: usize, y: usize, w: usize, h: usize, color: Color) {
    if w == 0 || h == 0 {
        return;
    }
    fill_rect_global(x, y, w, 1, color);
    fill_rect_global(x, y + h.saturating_sub(1), w, 1, color);
    fill_rect_global(x, y, 1, h, color);
    fill_rect_global(x + w.saturating_sub(1), y, 1, h, color);
}

pub fn draw_text_at(x: usize, y: usize, text: &str, fg: Color, bg: Color) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            let mut cx = x;
            for ch in text.chars() {
                if cx + CHAR_W >= c.info.width {
                    break;
                }
                c.draw_glyph(cx, y, ch, fg, bg);
                cx += CHAR_W;
            }
        }
    });
}

pub fn draw_cursor(x: usize, y: usize) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(ref mut c) = *CONSOLE.lock() {
            let white = Color { r: 248, g: 250, b: 252 };
            let border = Color { r: 15, g: 23, b: 42 };
            for row in 0..12usize {
                for col in 0..=row.min(7) {
                    let color = if col == 0 || col == row.min(7) || row == 11 {
                        border
                    } else {
                        white
                    };
                    c.write_pixel(x + col, y + row, color);
                }
            }
        }
    });
}

#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {{
        $crate::serial::_print(format_args!($($arg)*));
        $crate::fb::_print(format_args!($($arg)*));
    }};
}

#[macro_export]
macro_rules! kprintln {
    () => {{
        $crate::serial_println!();
        $crate::fb::_print(format_args!("\n"));
    }};
    ($fmt:expr) => {{
        $crate::serial_println!($fmt);
        $crate::fb::_print(format_args!(concat!($fmt, "\n")));
    }};
    ($fmt:expr, $($arg:tt)*) => {{
        $crate::serial_println!($fmt, $($arg)*);
        $crate::fb::_print(format_args!(concat!($fmt, "\n"), $($arg)*));
    }};
}

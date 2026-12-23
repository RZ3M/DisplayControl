//! Drawing: a 32-bit back buffer with anti-aliased rounded shapes (signed-distance
//! coverage, computed only inside each shape's bounding box), GDI ClearType text, and
//! icons rendered from the Segoe Fluent Icons font.
//!
//! This keeps the UI crisp at any DPI without Direct2D/Direct3D, so the process never
//! loads a GPU driver and stays a few MB in memory.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{HWND, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    ABC, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
    DrawTextW, FONT_QUALITY, GdiFlush, GetCharABCWidthsW, GetTextExtentPoint32W, HBITMAP, HDC, HFONT, HGDIOBJ, HMONITOR,
    OUT_DEFAULT_PRECIS, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT, TextOutW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};
use windows::core::{PCWSTR, w};

use crate::theme::Rgb;
use crate::util::utf16;

pub const GLYPH_BRIGHTNESS: char = '\u{E706}';
pub const GLYPH_SETTINGS: char = '\u{E713}';
pub const GLYPH_MONITOR: char = '\u{E7F4}';
pub const GLYPH_BACK: char = '\u{E72B}';
pub const GLYPH_MINUS: char = '\u{E738}';
pub const GLYPH_PLUS: char = '\u{E710}';
pub const GLYPH_POWER: char = '\u{E7E8}';
pub const GLYPH_NIGHT: char = '\u{F08C}';

const ICON_FONT: PCWSTR = w!("Segoe Fluent Icons");
const TEXT_FONT: PCWSTR = w!("Segoe UI Variable Text");

/// Effective DPI scale (1.0 = 100 %) of a monitor.
pub fn monitor_scale(hmon: HMONITOR) -> f32 {
    let (mut x, mut y) = (96u32, 96u32);
    unsafe {
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x.max(96) as f32 / 96.0
}

// ---- Fonts -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Font {
    Body,
    Strong,
    Caption,
    Title,
    Icon,
    IconSmall,
}

/// The UI fonts at one DPI scale.
pub struct Fonts {
    pub scale: f32,
    handles: [HFONT; 6],
}

fn make_font(px: f32, weight: i32, face: PCWSTR, quality: FONT_QUALITY) -> HFONT {
    unsafe {
        CreateFontW(
            -(px.round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            quality,
            0,
            face,
        )
    }
}

impl Fonts {
    pub fn new(scale: f32) -> Fonts {
        let s = scale;
        Fonts {
            scale,
            handles: [
                make_font(14.0 * s, 400, TEXT_FONT, CLEARTYPE_QUALITY),
                make_font(14.0 * s, 600, TEXT_FONT, CLEARTYPE_QUALITY),
                make_font(12.0 * s, 400, TEXT_FONT, CLEARTYPE_QUALITY),
                make_font(15.0 * s, 600, TEXT_FONT, CLEARTYPE_QUALITY),
                make_font(16.0 * s, 400, ICON_FONT, ANTIALIASED_QUALITY),
                make_font(12.0 * s, 400, ICON_FONT, ANTIALIASED_QUALITY),
            ],
        }
    }

    pub fn get(&self, f: Font) -> HFONT {
        self.handles[f as usize]
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for h in self.handles {
            unsafe {
                let _ = DeleteObject(h.into());
            }
        }
    }
}

// ---- Canvas ------------------------------------------------------------------------------

/// An off-screen 32-bit top-down DIB that GDI and our rasterizer both draw into.
pub struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

fn dib(w: i32, h: i32) -> Option<(HBITMAP, *mut u32)> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()? };
    (!bits.is_null()).then_some((bmp, bits as *mut u32))
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let Some((bitmap, bits)) = dib(w, h) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bitmap.into());
            SetBkMode(dc, TRANSPARENT);
            Some(Canvas { dc, bitmap, old, bits, w, h })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe {
            let _ = GdiFlush(); // finish pending GDI text before touching the bits
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize)
        }
    }

    pub fn clear(&mut self, c: Rgb) {
        let v = c.bgra();
        self.pixels().fill(v);
    }

    /// Pixel-aligned opaque fill.
    pub fn fill_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Rgb) {
        let (w, h) = (self.w, self.h);
        let (x0, x1, y0, y1) = (x0.clamp(0, w), x1.clamp(0, w), y0.clamp(0, h), y1.clamp(0, h));
        let v = c.bgra();
        let px = self.pixels();
        for y in y0..y1 {
            px[(y * w + x0) as usize..(y * w + x1) as usize].fill(v);
        }
    }

    /// Anti-aliased rounded rectangle. `stroke` > 0 draws only an inner outline that wide.
    #[allow(clippy::too_many_arguments)]
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, stroke: f32, c: Rgb, alpha: f32) {
        if w <= 0.0 || h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
        let (hx, hy) = (w * 0.5, h * 0.5);
        let (cx, cy) = (x + hx, y + hy);
        let (cw, ch) = (self.w, self.h);
        let x0 = (x.floor() as i32).clamp(0, cw);
        let x1 = ((x + w).ceil() as i32).clamp(0, cw);
        let y0 = (y.floor() as i32).clamp(0, ch);
        let y1 = ((y + h).ceil() as i32).clamp(0, ch);
        let px = self.pixels();
        for py in y0..y1 {
            let qy = (py as f32 + 0.5 - cy).abs() - (hy - r);
            let row = (py * cw) as usize;
            for pxi in x0..x1 {
                let qx = (pxi as f32 + 0.5 - cx).abs() - (hx - r);
                let (ox, oy) = (qx.max(0.0), qy.max(0.0));
                let d = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r;
                let mut cov = (0.5 - d).clamp(0.0, 1.0);
                if stroke > 0.0 {
                    cov -= (0.5 - (d + stroke)).clamp(0.0, 1.0);
                }
                if cov > 0.0 {
                    blend(&mut px[row + pxi as usize], c, cov * alpha);
                }
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgb, alpha: f32) {
        self.round_rect(cx - r, cy - r, r * 2.0, r * 2.0, r, 0.0, c, alpha);
    }

    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, c: Rgb, alpha: f32) {
        self.round_rect(cx - r, cy - r, r * 2.0, r * 2.0, r, width, c, alpha);
    }

    pub fn text(&mut self, font: HFONT, s: &str, r: RECT, c: Rgb, flags: DRAW_TEXT_FORMAT) {
        // An empty slice's pointer is dangling (0x2 for u16), and DrawTextW reads it even
        // when the length is 0: that crashed inside user32. Nothing to draw anyway.
        if s.is_empty() {
            return;
        }
        let mut buf = utf16(s);
        let mut rc = r;
        unsafe {
            // The font is selected only for this call: a font left selected in a DC can't be
            // deleted (DeleteObject fails silently), which would leak a GDI handle.
            let old = SelectObject(self.dc, font.into());
            SetTextColor(self.dc, c.colorref());
            DrawTextW(self.dc, &mut buf, &mut rc, flags | DT_NOPREFIX);
            SelectObject(self.dc, old);
        }
    }

    pub fn text_width(&self, font: HFONT, s: &str) -> i32 {
        if s.is_empty() {
            return 0; // (same dangling-pointer concern as in `text`)
        }
        let buf = utf16(s);
        let mut size = SIZE::default();
        unsafe {
            let old = SelectObject(self.dc, font.into());
            let _ = GetTextExtentPoint32W(self.dc, &buf, &mut size);
            SelectObject(self.dc, old);
        }
        size.cx
    }

    pub fn present(&self, dst: HDC) {
        unsafe {
            let _ = BitBlt(dst, 0, 0, self.w, self.h, Some(self.dc), 0, 0, SRCCOPY);
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[inline]
fn blend(p: &mut u32, c: Rgb, a: f32) {
    let ia = (a * 255.0 + 0.5) as u32;
    let inv = 255 - ia;
    let d = *p;
    let mix = |src: u8, shift: u32| ((src as u32 * ia + ((d >> shift) & 0xFF) * inv + 127) / 255) << shift;
    *p = 0xFF00_0000 | mix(c.0, 16) | mix(c.1, 8) | mix(c.2, 0);
}

/// Single-line, vertically centred text flags.
pub const LINE: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0);
pub const LINE_CENTER: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(LINE.0 | DT_CENTER.0);

// ---- Icons -------------------------------------------------------------------------------

/// Renders a Segoe Fluent Icons glyph into an alpha-blended icon (e.g. the tray icon).
pub fn glyph_icon(glyph: char, size: i32, color: Rgb) -> Option<HICON> {
    let size = size.max(16);
    let mut cv = Canvas::new(size, size)?;
    cv.clear(Rgb(0, 0, 0));
    let font = make_font(size as f32, 400, ICON_FONT, ANTIALIASED_QUALITY);
    let rc = RECT { left: 0, top: 0, right: size, bottom: size };
    cv.text(font, &glyph.to_string(), rc, Rgb(255, 255, 255), LINE_CENTER);
    unsafe {
        let _ = DeleteObject(font.into());
    }
    coverage_icon(cv, color)
}

/// Renders the tray icon with a brightness value (0-100): a small sun, so the icon still
/// says what it is, above the number, drawn as large as the space below allows.
pub fn number_icon(value: u32, size: i32, color: Rgb) -> Option<HICON> {
    let size = size.max(16);
    let s = size as f32;
    let text = utf16(&value.min(100).to_string());
    let mut cv = Canvas::new(size, size)?;
    cv.clear(Rgb(0, 0, 0));
    // The sun takes the top ~40 %; at 24 px that is a 10 px sun over 13 px digits.
    let hs = (s * 0.40).round();
    let r = hs / 2.0;
    let disc = r * 0.44;
    let hw = (r * 0.13).max(0.6);
    let gap = (r * 0.18).max(0.8);
    sun(&mut cv, s / 2.0, r, disc, disc + gap + hw, r - hw, hw);
    let top = hs as i32 + (s * 0.06).round().max(1.0) as i32;
    fit_digits(&mut cv, &text, 0, top, size, size - top)?;
    coverage_icon(cv, color)
}
/// Draws a sun in white: a disc of radius `disc` (0 for none) and eight round-capped rays
/// whose cap centres run from radius `r0` to `r1`, `hw` half-width. Coverage from signed
/// distances, so it stays smooth at any size.
fn sun(cv: &mut Canvas, cx: f32, cy: f32, disc: f32, r0: f32, r1: f32, hw: f32) {
    const D: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const DIRS: [(f32, f32); 8] = [(1.0, 0.0), (D, D), (0.0, 1.0), (-D, D), (-1.0, 0.0), (-D, -D), (0.0, -1.0), (D, -D)];
    let r0 = r0.min(r1);
    let reach = r1 + hw + 1.0;
    let (w, h) = (cv.w, cv.h);
    let px = cv.pixels();
    for y in ((cy - reach).floor() as i32).max(0)..((cy + reach).ceil() as i32).min(h) {
        for x in ((cx - reach).floor() as i32).max(0)..((cx + reach).ceil() as i32).min(w) {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let mut d = if disc > 0.0 { (dx * dx + dy * dy).sqrt() - disc } else { f32::MAX };
            for (ux, uy) in DIRS {
                // Not f32::clamp: its panic message would link in float formatting (~20 KB).
                let t = (dx * ux + dy * uy).max(r0).min(r1);
                let (qx, qy) = (dx - ux * t, dy - uy * t);
                d = d.min((qx * qx + qy * qy).sqrt() - hw);
            }
            let v = ((0.5 - d).clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
            let p = &mut px[(y * w + x) as usize];
            if v > *p & 0xFF {
                *p = 0xFF00_0000 | v << 16 | v << 8 | v;
            }
        }
    }
}

/// Draws `text` (digits) in white, as large as fits in the `bw` × `bh` box at (`bx`, `by`),
/// with its ink centred in the box.
///
/// Digits are placed by their ink (A/B/C glyph widths) with a small even gap, not by their
/// advance widths: Segoe UI's digits are tabular, so "100" would otherwise be mostly air
/// around the "1" and come out tiny. They are drawn on a scratch canvas big enough that
/// nothing clips, then the ink is copied over: digits sit on the baseline, so no text box
/// would centre them.
fn fit_digits(cv: &mut Canvas, text: &[u16], bx: i32, by: i32, bw: i32, bh: i32) -> Option<()> {
    let (bw, bh) = (bw.max(1), bh.max(1));
    let big = 2 * bw.max(bh) + 8;
    let mut work = Canvas::new(big, big)?;
    // Digits are about 0.7 em tall: start there and shrink until the ink fits the box.
    let mut px = (bh as f32 / 0.70).ceil();
    loop {
        let last = px <= 6.0;
        let font = make_font(px, 600, TEXT_FONT, ANTIALIASED_QUALITY);
        let gap = (px * 0.08).round().max(1.0) as i32;
        let mut drawn = false;
        unsafe {
            let old = SelectObject(work.dc, font.into());
            if let Some((_, xs)) = ink_layout(work.dc, text, gap).filter(|(w, _)| *w <= bw || last) {
                work.clear(Rgb(0, 0, 0));
                SetTextColor(work.dc, Rgb(255, 255, 255).colorref());
                for (c, x) in text.iter().zip(xs) {
                    let _ = TextOutW(work.dc, 4 + x, 4, &[*c]);
                }
                drawn = true;
            }
            SelectObject(work.dc, old);
            let _ = DeleteObject(font.into());
        }
        if drawn {
            let src = work.pixels();
            let bounds = ink_bounds(src, big as usize);
            let fits = bounds.is_some_and(|(l, t, r, b)| r - l < bw as usize && b - t < bh as usize);
            if fits || last {
                if let Some(b) = bounds {
                    copy_ink(src, big as usize, b, cv, bx, by, bw, bh);
                }
                return Some(());
            }
        } else if last {
            return Some(());
        }
        px -= 1.0;
    }
}

/// Pen positions that put each character's ink `gap` pixels after the previous one's,
/// and the total ink width. Uses the font selected into `dc`.
unsafe fn ink_layout(dc: HDC, text: &[u16], gap: i32) -> Option<(i32, Vec<i32>)> {
    let mut x = 0;
    let mut xs = Vec::with_capacity(text.len());
    for (i, &c) in text.iter().enumerate() {
        let mut abc = ABC::default();
        if !unsafe { GetCharABCWidthsW(dc, c as u32, c as u32, &mut abc) }.as_bool() {
            return None;
        }
        if i > 0 {
            x += gap;
        }
        xs.push(x - abc.abcA); // the pen goes A pixels left of where the ink starts
        x += abc.abcB as i32;
    }
    Some((x, xs))
}

/// Bounding box (left, top, right, bottom, inclusive) of the non-black pixels of a square image.
fn ink_bounds(src: &[u32], n: usize) -> Option<(usize, usize, usize, usize)> {
    let inked = |p: &u32| p & 0x00FF_FFFF != 0;
    let row = |y: usize| src[y * n..(y + 1) * n].iter().any(inked);
    let col = |x: usize| (0..n).any(|y| inked(&src[y * n + x]));
    let top = (0..n).find(|&y| row(y))?;
    let bottom = (0..n).rfind(|&y| row(y))?;
    let left = (0..n).find(|&x| col(x))?;
    let right = (0..n).rfind(|&x| col(x))?;
    Some((left, top, right, bottom))
}

/// Copies the `bounds` part of the square image `src` (`sn` wide) to the centre of the
/// box at (`bx`, `by`), `bw` × `bh`, in `dst`, clipped to the box.
#[allow(clippy::too_many_arguments)]
fn copy_ink(src: &[u32], sn: usize, bounds: (usize, usize, usize, usize), dst: &mut Canvas, bx: i32, by: i32, bw: i32, bh: i32) {
    let (l, t, r, b) = bounds;
    let iw = (r - l + 1).min(bw as usize);
    let ih = (b - t + 1).min(bh as usize);
    let dx = (bx.max(0) as usize) + (bw as usize - iw) / 2;
    let dy = (by.max(0) as usize) + (bh as usize - ih) / 2;
    let dn = dst.w as usize;
    let rows = dst.h as usize;
    let out = dst.pixels();
    for y in 0..ih.min(rows.saturating_sub(dy)) {
        let w = iw.min(dn.saturating_sub(dx));
        let s = (t + y) * sn + l;
        let d = (dy + y) * dn + dx;
        out[d..d + w].copy_from_slice(&src[s..s + w]);
    }
}
/// Turns white-on-black text in `cv` into an alpha-blended icon of `color`.
fn coverage_icon(mut cv: Canvas, color: Rgb) -> Option<HICON> {
    let size = cv.w;
    // White-on-black grayscale coverage becomes the alpha channel (premultiplied).
    for p in cv.pixels().iter_mut() {
        let a = (*p >> 8) & 0xFF;
        let pre = |v: u8| (v as u32 * a + 127) / 255;
        *p = (a << 24) | (pre(color.0) << 16) | (pre(color.1) << 8) | pre(color.2);
    }

    unsafe {
        // Copy the pixels into a bitmap that is not selected into any DC.
        let (color_bmp, bits) = dib(size, size)?;
        std::ptr::copy_nonoverlapping(cv.bits, bits, (size * size) as usize);
        let mask = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color_bmp };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(mask.into());
        let _ = DeleteObject(color_bmp.into());
        icon
    }
}

/// Applies Windows 11 rounded corners and theme-matched border to a popup.
pub fn style_popup(hwnd: HWND, dark: bool, border: Rgb) {
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    };
    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const c_void, 4);
        let dark: i32 = dark as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const c_void, 4);
        let color = border.colorref();
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &color as *const _ as *const c_void, 4);
    }
}

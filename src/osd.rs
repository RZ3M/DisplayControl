//! The small brightness indicator shown at the bottom centre of the screen when a
//! shortcut, a brightness key or the tray wheel changes brightness. It never takes focus
//! and lets clicks pass through.

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, DT_RIGHT, EndPaint, GetMonitorInfoW, HDC, HMONITOR, InvalidateRect, MONITORINFO, PAINTSTRUCT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOPMOST, KillTimer, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer,
    SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_PAINT, WM_TIMER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::app::{self, State, with};
use crate::gfx::{self, Canvas, Font, Fonts, GLYPH_BRIGHTNESS, LINE, LINE_CENTER};
use crate::theme::Theme;

pub const CLASS: PCWSTR = w!("DisplayControl.Osd");

const W: f32 = 208.0;
const H: f32 = 48.0;
const HIDE_AFTER_MS: u32 = 1500;
const TIMER_HIDE: usize = 1;

#[derive(Default)]
pub struct Osd {
    pub hwnd: HWND,
    pub visible: bool,
    value: u32,
    scale: f32,
    fonts: Option<Fonts>,
    canvas: Option<Canvas>,
    w: i32,
    h: i32,
}

impl Osd {
    pub fn create(hinst: HINSTANCE, theme: &Theme) -> Osd {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                CLASS,
                w!("Brightness"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinst),
                None,
            )
            .unwrap_or_default()
        };
        gfx::style_popup(hwnd, theme.dark, theme.border);
        Osd { hwnd, scale: 1.0, ..Default::default() }
    }

    pub fn release(&mut self) {
        self.canvas = None;
        self.fonts = None;
    }
}

pub fn register(hinst: HINSTANCE) {
    app::register_class(hinst, CLASS, Some(proc));
}

/// Shows (or updates) the indicator on `hmon` with `value` percent.
pub fn show(value: u32, hmon: HMONITOR) {
    let placed = with(|s| {
        let work = unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            mi.rcWork
        };
        let o = &mut s.osd;
        let k = gfx::monitor_scale(hmon);
        if o.fonts.as_ref().is_none_or(|f| f.scale != k) {
            o.fonts = Some(Fonts::new(k));
        }
        o.scale = k;
        o.value = value;
        o.w = (W * k).round() as i32;
        o.h = (H * k).round() as i32;
        o.visible = true;
        let x = (work.left + work.right - o.w) / 2;
        let y = work.bottom - o.h - (24.0 * k).round() as i32;
        Some((o.hwnd, x, y, o.w, o.h))
    });
    if let Some((hwnd, x, y, w, h)) = placed {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let _ = InvalidateRect(Some(hwnd), None, false);
            SetTimer(Some(hwnd), TIMER_HIDE, HIDE_AFTER_MS, None);
        }
    }
}

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                with(|s| paint(s, hdc));
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_TIMER if wp.0 == TIMER_HIDE => {
                let _ = KillTimer(Some(hwnd), TIMER_HIDE);
                with(|s| s.osd.visible = false);
                let _ = ShowWindow(hwnd, SW_HIDE);
                app::schedule_trim();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn paint(s: &mut State, hdc: HDC) {
    let t = s.theme;
    let o = &mut s.osd;
    if o.w <= 0 || o.h <= 0 {
        return;
    }
    let mut cv = match o.canvas.take() {
        Some(cv) if cv.w == o.w && cv.h == o.h => cv,
        _ => match Canvas::new(o.w, o.h) {
            Some(cv) => cv,
            None => return,
        },
    };
    let k = o.scale;
    let px = |v: f32| (v * k).round() as i32;
    cv.clear(t.bg);
    if let Some(fonts) = &o.fonts {
        let rc = |x0: f32, x1: f32| windows::Win32::Foundation::RECT { left: px(x0), top: 0, right: px(x1), bottom: o.h };
        cv.text(fonts.get(Font::Icon), &GLYPH_BRIGHTNESS.to_string(), rc(12.0, 40.0), t.text, LINE_CENTER);
        let (x0, x1, cy) = (52.0 * k, (W - 56.0) * k, H * 0.5 * k);
        let frac = o.value as f32 / 100.0;
        cv.round_rect(x0, cy - 2.0 * k, x1 - x0, 4.0 * k, 2.0 * k, 0.0, t.track, 1.0);
        if frac > 0.0 {
            cv.round_rect(x0, cy - 2.0 * k, (x1 - x0) * frac, 4.0 * k, 2.0 * k, 0.0, t.accent, 1.0);
        }
        cv.text(fonts.get(Font::Body), &o.value.to_string(), rc(W - 52.0, W - 16.0), t.text, LINE | DT_RIGHT);
    }
    cv.present(hdc);
    o.canvas = Some(cv);
}

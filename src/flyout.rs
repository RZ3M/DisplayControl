//! The flyout that opens from the tray icon, styled like Windows 11 Quick Settings.
//!
//! * Main page: one slider per display (drag, click, mouse wheel, arrow keys) and Night light.
//! * Settings page: shortcuts (click a field, then press the new combination), step
//!   size and toggles.
//!
//! Layout and painting share one function ([`build`]) so hit-testing always matches
//! what is drawn. All sizes are in device-independent pixels and scaled per monitor.

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, DRAW_TEXT_FORMAT, DT_NOPREFIX, DT_RIGHT, DT_WORDBREAK, EndPaint, GetMonitorInfoW, HDC, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, HWND_TOPMOST, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetForegroundWindow, SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE,
    WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

/// Lives in `UI::Controls` in the `windows` crate; declared here to avoid that whole feature.
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::app::{self, State, with};
use crate::display::{Backend, Display, Status};
use crate::gfx::{
    self, Canvas, Font, Fonts, GLYPH_BACK, GLYPH_BRIGHTNESS, GLYPH_MINUS, GLYPH_MONITOR, GLYPH_NIGHT, GLYPH_PLUS,
    GLYPH_POWER, GLYPH_SETTINGS, LINE, LINE_CENTER,
};
use crate::keys::{self, VK_BACK, VK_DELETE, VK_ESCAPE};
use crate::nightlight;
use crate::settings::{self, Hotkey};
use crate::theme::{Rgb, Theme};
use crate::tray;
use crate::util::{contains, lparam_point, tick};

pub const CLASS: PCWSTR = w!("DisplayControl.Flyout");

const W: f32 = 360.0;
const PAD: f32 = 16.0;
const MARGIN: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Main,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Hit {
    #[default]
    None,
    Slider(usize),
    DisplaySettings,
    Gear,
    Back,
    Hotkey(u8),
    StepMinus,
    StepPlus,
    Toggle(u8),
    Quit,
}

#[derive(Default)]
pub struct Flyout {
    pub hwnd: HWND,
    pub visible: bool,
    pub page: Page,
    scale: f32,
    fonts: Option<Fonts>,
    canvas: Option<Canvas>,
    items: Vec<(Hit, RECT)>,
    hot: Hit,
    pressed: Hit,
    drag: Option<usize>,
    focus: usize,
    /// Which shortcut is being recorded (0 = up, 1 = down).
    capture: Option<u8>,
    /// The last key pressed while recording needs a modifier.
    capture_hint: bool,
    hidden_at: u64,
    tracking: bool,
    wheel: i32,
    /// Screen anchor: the corner of the work area next to the tray icon.
    x_edge: i32,
    y_edge: i32,
    from_left: bool,
    from_top: bool,
    w: i32,
    h: i32,
}

impl Flyout {
    pub fn create(hinst: HINSTANCE, theme: &Theme) -> Flyout {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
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
        Flyout { hwnd, scale: 1.0, ..Default::default() }
    }

    /// Frees the back buffer and fonts (they are recreated on the next show).
    pub fn release(&mut self) {
        self.canvas = None;
        self.fonts = None;
    }

    pub fn invalidate(&self) {
        if self.visible {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    pub fn clamp_focus(&mut self, count: usize) {
        self.focus = self.focus.min(count.saturating_sub(1));
    }

    fn ensure_fonts(&mut self) {
        if self.fonts.as_ref().is_none_or(|f| f.scale != self.scale) {
            self.fonts = Some(Fonts::new(self.scale));
        }
    }
}

pub fn register(hinst: HINSTANCE) {
    app::register_class(hinst, CLASS, Some(proc));
}

// ---- Show / hide -------------------------------------------------------------------------

pub fn toggle() {
    let (visible, just_hidden) = with(|s| (s.fly.visible, tick().saturating_sub(s.fly.hidden_at) < 300));
    if visible {
        hide();
    } else if !just_hidden {
        // (Clicking the tray icon while open first deactivates, and so hides, the
        // flyout; that same click must not immediately reopen it.)
        show(Page::Main);
    }
}

pub fn show(page: Page) {
    let main = app::main_hwnd();
    let anchor = tray::icon_rect(main);
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }

    let placed = with(|s| {
        app::refresh_displays(s);
        s.autostart = settings::autostart_enabled();
        s.night_light = nightlight::get() == Some(true);
        let pt = anchor.map_or(cursor, |r| POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });
        let (mon, work) = unsafe {
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            (mi.rcMonitor, mi.rcWork)
        };
        let k = gfx::monitor_scale(unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) });
        let margin = (MARGIN * k).round() as i32;

        let f = &mut s.fly;
        f.page = page;
        f.hot = Hit::None;
        f.pressed = Hit::None;
        f.drag = None;
        f.capture = None;
        f.wheel = 0;
        f.tracking = false;
        f.scale = k;
        f.ensure_fonts();
        f.from_left = pt.x < (mon.left + mon.right) / 2;
        f.x_edge = if f.from_left { work.left + margin } else { work.right - margin };
        f.from_top = work.top > mon.top && pt.y < (mon.top + mon.bottom) / 2;
        f.y_edge = if f.from_top {
            work.top + margin // taskbar at the top: open downwards
        } else if work.bottom < mon.bottom {
            work.bottom - margin
        } else {
            // Auto-hidden taskbar: sit just above the icon.
            anchor.map_or(mon.bottom, |r| r.top.min(mon.bottom)) - margin
        };
        f.visible = true;
        Some(place(s))
    });
    crate::worker::refresh_all();

    if let Some(Some((hwnd, x, y, w, h))) = placed {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Computes size and position for the current page; stores the size.
fn place(s: &mut State) -> Option<(HWND, i32, i32, i32, i32)> {
    let (_, height) = build(s, None);
    let f = &mut s.fly;
    let w = (W * f.scale).round() as i32;
    let h = (height * f.scale).round() as i32;
    f.w = w;
    f.h = h;
    let x = if f.from_left { f.x_edge } else { f.x_edge - w };
    let y = if f.from_top { f.y_edge } else { f.y_edge - h };
    Some((f.hwnd, x, y, w, h))
}

/// Re-applies size/position after the page or the display list changed.
pub fn relayout() {
    let placed = with(|s| if s.fly.visible { place(s) } else { None });
    if let Some((hwnd, x, y, w, h)) = placed {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn hide() {
    let hidden = with(|s| {
        if !s.fly.visible {
            return None;
        }
        let f = &mut s.fly;
        f.visible = false;
        f.hidden_at = tick();
        f.drag = None;
        Some((f.hwnd, f.capture.take().is_some()))
    });
    if let Some((hwnd, was_capturing)) = hidden {
        if was_capturing {
            keys::cancel_capture();
        }
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        app::schedule_trim();
    }
}

pub fn redraw() {
    with(|s| s.fly.invalidate());
}

fn set_page(page: Page) {
    let was_capturing = with(|s| {
        s.fly.page = page;
        s.fly.hot = Hit::None;
        s.fly.capture.take().is_some()
    });
    if was_capturing {
        keys::cancel_capture();
    }
    relayout();
}

// ---- Window procedure --------------------------------------------------------------------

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
            WM_MOUSEMOVE => {
                on_move(hwnd, lparam_point(lp));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with(|s| {
                    s.fly.tracking = false;
                    if s.fly.drag.is_none() && s.fly.hot != Hit::None {
                        s.fly.hot = Hit::None;
                        s.fly.invalidate();
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                on_down(hwnd, lparam_point(lp));
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                on_up(lparam_point(lp));
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                with(|s| {
                    s.fly.drag = None;
                    s.fly.pressed = Hit::None;
                    s.fly.invalidate();
                });
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let mut p = lparam_point(lp);
                let _ = ScreenToClient(hwnd, &mut p);
                on_wheel(p, ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as i32);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                on_key(wp.0 as u32);
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    hide();
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                hide(); // Alt+F4 hides; the app keeps running in the tray
                LRESULT(0)
            }
            WM_DPICHANGED => {
                // We size the flyout ourselves for the target monitor; just follow the DPI.
                let k = ((wp.0 >> 16) & 0xFFFF) as f32 / 96.0;
                with(|s| {
                    if (s.fly.scale - k).abs() > 0.01 {
                        s.fly.scale = k;
                        s.fly.ensure_fonts();
                        s.fly.canvas = None;
                    }
                });
                relayout();
                LRESULT(0)
            }
            keys::MSG_CAPTURED => {
                on_captured(hwnd, wp.0 as u32, lp.0 as u32);
                LRESULT(0)
            }
            keys::MSG_UNHOOK => {
                if !keys::capturing() {
                    keys::unhook();
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn hit_at(s: &State, p: POINT) -> Hit {
    s.fly.items.iter().rev().find(|(_, r)| contains(r, p.x, p.y)).map_or(Hit::None, |(h, _)| *h)
}

fn on_move(hwnd: HWND, p: POINT) {
    let track = with(|s| {
        if let Some(i) = s.fly.drag {
            drag_to(s, i, p.x);
            return false;
        }
        let h = hit_at(s, p);
        if h != s.fly.hot {
            s.fly.hot = h;
            s.fly.invalidate();
        }
        !std::mem::replace(&mut s.fly.tracking, true)
    });
    if track {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut tme);
        }
    }
}

/// Slider value under client x for display `i`.
fn drag_to(s: &mut State, i: usize, x: i32) {
    let Some(r) = s.fly.items.iter().find(|(h, _)| *h == Hit::Slider(i)).map(|(_, r)| *r) else { return };
    let pad = (12.0 * s.fly.scale).round() as i32;
    let (x0, x1) = (r.left + pad, r.right - pad);
    let v = ((x - x0) as f32 / (x1 - x0).max(1) as f32 * 100.0).round().clamp(0.0, 100.0) as u32;
    if app::set_value(s, i, v) {
        s.fly.invalidate();
    }
}

fn on_down(hwnd: HWND, p: POINT) {
    let (capture_mouse, stop_recording) = with(|s| {
        let h = hit_at(s, p);
        s.fly.pressed = h;
        let stop = matches!(s.fly.capture, Some(k) if h != Hit::Hotkey(k));
        if stop {
            s.fly.capture = None;
        }
        if let Hit::Slider(i) = h {
            s.fly.drag = Some(i);
            s.fly.focus = i;
            drag_to(s, i, p.x);
        }
        s.fly.invalidate();
        (h != Hit::None, stop)
    });
    if stop_recording {
        keys::cancel_capture();
    }
    if capture_mouse {
        unsafe {
            SetCapture(hwnd);
        }
    }
}

fn on_up(p: POINT) {
    let action = with(|s| {
        let pressed = std::mem::take(&mut s.fly.pressed);
        let dragged = s.fly.drag.take().is_some();
        s.fly.invalidate();
        let h = hit_at(s, p);
        if dragged || h == Hit::None || h != pressed { Action::None } else { activate(s, h) }
    });
    unsafe {
        let _ = ReleaseCapture();
    }
    perform(action);
}

fn on_wheel(p: POINT, delta: i32) {
    with(|s| {
        if s.fly.page != Page::Main || s.displays.is_empty() {
            return;
        }
        let i = match hit_at(s, p) {
            Hit::Slider(i) => i,
            _ => s.fly.focus.min(s.displays.len() - 1),
        };
        s.fly.wheel += delta;
        let notches = s.fly.wheel / 120;
        s.fly.wheel -= notches * 120;
        if notches != 0 {
            let v = (s.displays[i].value as i32 + notches * s.settings.step as i32).clamp(0, 100) as u32;
            if app::set_value(s, i, v) {
                s.fly.invalidate();
            }
        }
    });
}

fn on_key(vk: u32) {
    let action = with(|s| {
        if vk == VK_ESCAPE {
            return Action::Hide;
        }
        if s.fly.page != Page::Main || s.displays.is_empty() {
            return Action::None;
        }
        let n = s.displays.len();
        let i = s.fly.focus.min(n - 1);
        let v = s.displays[i].value as i32;
        let target = match vk {
            0x25 | 0x28 => v - 1,  // Left, Down
            0x26 | 0x27 => v + 1,  // Up, Right
            0x21 => v + 10,        // Page Up
            0x22 => v - 10,        // Page Down
            0x24 => 0,             // Home
            0x23 => 100,           // End
            0x09 => {
                s.fly.focus = (i + 1) % n; // Tab: next display
                return Action::None;
            }
            _ => return Action::None,
        };
        if app::set_value(s, i, target.clamp(0, 100) as u32) {
            s.fly.invalidate();
        }
        Action::None
    });
    perform(action);
}

fn on_captured(hwnd: HWND, mods: u32, vk: u32) {
    #[derive(Default)]
    enum Outcome {
        #[default]
        Nothing,
        Retry,
        Changed,
    }
    let outcome = with(|s| {
        let Some(k) = s.fly.capture else { return Outcome::Nothing };
        s.fly.invalidate();
        if vk == VK_ESCAPE && mods == 0 {
            s.fly.capture = None;
            return Outcome::Nothing;
        }
        let new = if (vk == VK_BACK || vk == VK_DELETE) && mods == 0 {
            Hotkey::NONE
        } else if mods == 0 && keys::needs_modifier(vk) {
            s.fly.capture_hint = true;
            return Outcome::Retry;
        } else {
            Hotkey { mods, vk }
        };
        let st = &mut s.settings;
        if k == 0 {
            st.up = new;
            if st.down == new {
                st.down = Hotkey::NONE;
            }
        } else {
            st.down = new;
            if st.up == new {
                st.up = Hotkey::NONE;
            }
        }
        st.save();
        s.fly.capture = None;
        Outcome::Changed
    });
    match outcome {
        Outcome::Retry => {
            keys::begin_capture(hwnd);
        }
        Outcome::Changed => {
            app::apply_hotkeys();
            redraw();
        }
        Outcome::Nothing => {}
    }
}

// ---- Actions -----------------------------------------------------------------------------

#[derive(Default)]
enum Action {
    #[default]
    None,
    Hide,
    Page(Page),
    DisplaySettings,
    BeginCapture,
    EndCapture,
    BrightnessKeys,
    TrayTip,
    TrayIcon,
    Theme,
    Autostart,
    NightLight,
    Quit,
}

fn activate(s: &mut State, h: Hit) -> Action {
    let st = &mut s.settings;
    let saved = |st: &mut settings::Settings| {
        st.save();
        Action::None
    };
    match h {
        Hit::DisplaySettings => Action::DisplaySettings,
        Hit::Gear => Action::Page(Page::Settings),
        Hit::Back => Action::Page(Page::Main),
        Hit::Hotkey(k) => {
            if s.fly.capture == Some(k) {
                s.fly.capture = None;
                Action::EndCapture
            } else {
                s.fly.capture = Some(k);
                s.fly.capture_hint = false;
                Action::BeginCapture
            }
        }
        Hit::StepMinus => {
            st.step = st.step.saturating_sub(1).max(1);
            saved(st)
        }
        Hit::StepPlus => {
            st.step = (st.step + 1).min(25);
            saved(st)
        }
        Hit::Toggle(0) => {
            st.pointer_only = !st.pointer_only;
            saved(st)
        }
        Hit::Toggle(1) => {
            st.brightness_keys = !st.brightness_keys;
            st.save();
            Action::BrightnessKeys
        }
        Hit::Toggle(2) => {
            st.tray_scroll = !st.tray_scroll;
            st.save();
            Action::TrayTip
        }
        Hit::Toggle(3) => {
            st.osd = !st.osd;
            saved(st)
        }
        Hit::Toggle(4) => Action::Autostart,
        Hit::Toggle(5) => {
            st.tray_number = !st.tray_number;
            st.save();
            Action::TrayIcon
        }
        Hit::Toggle(6) => {
            st.dark = !st.dark;
            st.save();
            Action::Theme
        }
        Hit::Toggle(7) => Action::NightLight,
        Hit::Quit => Action::Quit,
        _ => Action::None,
    }
}

fn perform(action: Action) {
    match action {
        Action::None => {}
        Action::Hide => hide(),
        Action::Page(p) => set_page(p),
        Action::DisplaySettings => {
            hide();
            app::open_display_settings();
        }
        Action::BeginCapture => {
            let hwnd = with(|s| s.fly.hwnd);
            if !keys::begin_capture(hwnd) {
                with(|s| s.fly.capture = None);
            }
            redraw();
        }
        Action::EndCapture => {
            keys::cancel_capture();
            redraw();
        }
        Action::BrightnessKeys => {
            app::apply_brightness_keys();
            redraw();
        }
        Action::TrayTip => {
            app::apply_tray_tip();
            redraw();
        }
        Action::TrayIcon => {
            app::apply_tray_icon();
            redraw();
        }
        Action::Theme => app::apply_theme(), // also repaints the flyout
        Action::Autostart => {
            app::toggle_autostart();
            redraw();
        }
        Action::NightLight => app::toggle_night_light(), // also repaints the flyout
        Action::Quit => {
            hide();
            app::quit();
        }
    }
}

// ---- Layout & painting -------------------------------------------------------------------

fn paint(s: &mut State, hdc: HDC) {
    let (w, h) = (s.fly.w, s.fly.h);
    if w <= 0 || h <= 0 {
        return;
    }
    s.fly.ensure_fonts();
    let mut cv = match s.fly.canvas.take() {
        Some(cv) if cv.w == w && cv.h == h => cv,
        _ => match Canvas::new(w, h) {
            Some(cv) => cv,
            None => return,
        },
    };
    let (items, _) = build(s, Some(&mut cv));
    cv.present(hdc);
    s.fly.items = items;
    s.fly.canvas = Some(cv);
}

/// Draws (if `cv` is given) and lays out the current page.
/// Returns the hit-test rectangles and the content height in DIPs.
fn build(s: &State, cv: Option<&mut Canvas>) -> (Vec<(Hit, RECT)>, f32) {
    let mut p = Painter { cv, k: s.fly.scale, fonts: s.fly.fonts.as_ref(), t: &s.theme, items: Vec::new() };
    if let Some(cv) = p.cv.as_deref_mut() {
        cv.clear(s.theme.bg);
    }
    let height = match s.fly.page {
        Page::Main => build_main(&mut p, s),
        Page::Settings => build_settings(&mut p, s),
    };
    (p.items, height)
}

fn tag(d: &Display) -> String {
    match (d.backend, d.status) {
        (_, Status::Probing) => "Checking…".into(),
        (Backend::Sdr, Status::Ready) => format!("HDR · SDR {} nits", d.nits()),
        (Backend::Sdr, _) => "HDR".into(),
        (Backend::Ddc, Status::Ready) => "DDC/CI".into(),
        (Backend::Ddc, _) => "SDR".into(),
        (Backend::Internal, _) => "Built-in".into(),
    }
}

fn hint(d: &Display) -> &'static str {
    match d.backend {
        Backend::Ddc => "No DDC/CI response. Turn on DDC/CI in the monitor's menu, or turn on HDR.",
        Backend::Sdr => "Windows didn't report an SDR brightness level for this display.",
        Backend::Internal => "Brightness isn't adjustable for this built-in display.",
    }
}

fn build_main(p: &mut Painter, s: &State) -> f32 {
    let t = *p.t;
    let f = &s.fly;
    let mut y = 12.0;

    if s.displays.is_empty() {
        p.text(Font::Body, "No displays found", PAD, y, W - PAD, y + 40.0, t.text2, LINE);
        y += 48.0;
    }

    for (i, d) in s.displays.iter().enumerate() {
        let tag = tag(d);
        let tag_w = p.text_width(Font::Caption, &tag);
        p.text(Font::Body, &d.name, PAD, y, W - PAD - tag_w - 12.0, y + 20.0, t.text, LINE);
        p.text(Font::Caption, &tag, W - PAD - tag_w - 4.0, y, W - PAD, y + 20.0, t.text2, LINE | DT_RIGHT);
        y += 22.0;

        let top = y;
        let cy = top + 18.0;
        match d.status {
            Status::Ready | Status::Probing => {
                let ready = d.status == Status::Ready;
                let icon_color = if ready { t.text } else { t.text3 };
                p.glyph(Font::Icon, GLYPH_BRIGHTNESS, PAD - 2.0, top, PAD + 22.0, top + 36.0, icon_color);
                let (x0, x1) = (PAD + 36.0, W - PAD - 46.0);
                let hit = Hit::Slider(i);
                if ready {
                    p.hit(hit, x0 - 12.0, top, x1 + 12.0, top + 36.0);
                }
                let tx = x0 + (x1 - x0) * d.value as f32 / 100.0;
                p.round_rect(x0, cy - 2.0, x1 - x0, 4.0, 2.0, if ready { t.track } else { t.text3 }, if ready { 1.0 } else { 0.5 });
                if ready {
                    if tx > x0 + 0.5 {
                        p.round_rect(x0, cy - 2.0, tx - x0, 4.0, 2.0, t.accent, 1.0);
                    }
                    p.circle(tx, cy, 10.0, t.thumb);
                    p.ring(tx, cy, 10.0, 1.0, t.thumb_border);
                    let inner = if f.drag == Some(i) || f.pressed == hit {
                        5.0
                    } else if f.hot == hit {
                        7.0
                    } else {
                        6.0
                    };
                    p.circle(tx, cy, inner, t.accent);
                }
                let value = if ready { d.value.to_string() } else { "…".into() };
                p.text(Font::Body, &value, W - PAD - 40.0, top, W - PAD, top + 36.0, icon_color, LINE | DT_RIGHT);
            }
            Status::Unsupported => {
                let flags = DRAW_TEXT_FORMAT(DT_WORDBREAK.0 | DT_NOPREFIX.0);
                p.text(Font::Caption, hint(d), PAD, top + 2.0, W - PAD, top + 36.0, t.text2, flags);
            }
        }
        y = top + 36.0 + 10.0;
    }

    let top = y;
    toggle_row(p, f, 7, "", s.night_light, &mut y);
    p.glyph(Font::Icon, GLYPH_NIGHT, PAD - 2.0, top, PAD + 22.0, top + 40.0, t.text);
    p.text(Font::Body, "Night light", PAD + 34.0, top, W - PAD - 56.0, top + 40.0, t.text, LINE);

    footer(p, s, y + 6.0, false)
}

fn build_settings(p: &mut Painter, s: &State) -> f32 {
    let t = *p.t;
    let f = &s.fly;
    let st = &s.settings;
    let mut y = 8.0;

    let back = (8.0, y + 4.0, 44.0, y + 40.0);
    p.button(Hit::Back, back, f);
    p.glyph(Font::Icon, GLYPH_BACK, back.0, back.1, back.2, back.3, t.text);
    p.text(Font::Title, "Settings", 52.0, y, W - PAD, y + 44.0, t.text, LINE);
    y += 48.0;

    p.text(Font::Caption, "Shortcuts", PAD, y, W - PAD, y + 20.0, t.text2, LINE);
    y += 24.0;

    for k in 0..2u8 {
        let label = if k == 0 { "Brightness up" } else { "Brightness down" };
        p.text(Font::Body, label, PAD, y, W - PAD - 190.0, y + 40.0, t.text, LINE);
        let r = (W - PAD - 180.0, y + 4.0, W - PAD, y + 36.0);
        let recording = f.capture == Some(k);
        let border = if recording { t.accent } else { t.control_border };
        let bw = if recording { 2.0 } else { 1.0 };
        p.round_rect(r.0, r.1, r.2 - r.0, r.3 - r.1, 4.0, border, 1.0);
        p.round_rect(r.0 + bw, r.1 + bw, r.2 - r.0 - 2.0 * bw, r.3 - r.1 - 2.0 * bw, 4.0 - bw, t.control, 1.0);
        if f.hot == Hit::Hotkey(k) && !recording {
            p.round_rect(r.0 + 1.0, r.1 + 1.0, r.2 - r.0 - 2.0, r.3 - r.1 - 2.0, 3.0, t.overlay, 0.04);
        }
        p.hit(Hit::Hotkey(k), r.0, r.1, r.2, r.3);
        let hk = if k == 0 { st.up } else { st.down };
        let (txt, color) = if recording {
            ("Press a shortcut…".to_string(), t.text2)
        } else if !hk.is_set() {
            ("Not set".to_string(), t.text3)
        } else if !s.hotkey_ok[k as usize] {
            (keys::hotkey_label(hk), t.error)
        } else {
            (keys::hotkey_label(hk), t.text)
        };
        p.text(Font::Body, &txt, r.0 + 10.0, r.1, r.2 - 8.0, r.3, color, LINE);
        y += 40.0;
    }

    // One status line under the shortcut fields.
    let (msg, color) = if f.capture.is_some() {
        if f.capture_hint {
            ("Add Ctrl, Alt, Shift or Win to that key", t.error)
        } else {
            ("Esc cancels · Backspace clears", t.text3)
        }
    } else if !s.hotkey_ok[0] || !s.hotkey_ok[1] {
        ("Shown in red: already used by another app", t.error)
    } else {
        ("", t.text3)
    };
    p.text(Font::Caption, msg, PAD, y - 2.0, W - PAD, y + 14.0, color, LINE | DT_RIGHT);
    y += 16.0;

    // Step size: [-] n [+]
    p.text(Font::Body, "Step size", PAD, y, W - PAD - 120.0, y + 40.0, t.text, LINE);
    let minus = (W - PAD - 112.0, y + 4.0, W - PAD - 80.0, y + 36.0);
    let plus = (W - PAD - 32.0, y + 4.0, W - PAD, y + 36.0);
    for (hit, r, glyph) in [(Hit::StepMinus, minus, GLYPH_MINUS), (Hit::StepPlus, plus, GLYPH_PLUS)] {
        p.round_rect(r.0, r.1, r.2 - r.0, r.3 - r.1, 4.0, t.control_border, 1.0);
        p.round_rect(r.0 + 1.0, r.1 + 1.0, r.2 - r.0 - 2.0, r.3 - r.1 - 2.0, 3.0, t.control, 1.0);
        p.button(hit, r, f);
        p.glyph(Font::IconSmall, glyph, r.0, r.1, r.2, r.3, t.text);
    }
    p.text(Font::Body, &st.step.to_string(), minus.2, y, plus.0, y + 40.0, t.text, LINE_CENTER);
    y += 40.0;

    toggle_row(p, f, 0, "Only the display under the pointer", st.pointer_only, &mut y);

    y += 6.0;
    p.text(Font::Caption, "General", PAD, y, W - PAD, y + 20.0, t.text2, LINE);
    y += 24.0;
    toggle_row(p, f, 6, "Dark mode", st.dark, &mut y);
    toggle_row(p, f, 1, "Keyboard brightness keys", st.brightness_keys, &mut y);
    toggle_row(p, f, 2, "Scroll on the tray icon", st.tray_scroll, &mut y);
    toggle_row(p, f, 5, "Show brightness on the tray icon", st.tray_number, &mut y);
    toggle_row(p, f, 3, "On-screen indicator", st.osd, &mut y);
    toggle_row(p, f, 4, "Start with Windows", s.autostart, &mut y);

    footer(p, s, y + 8.0, true)
}

fn toggle_row(p: &mut Painter, f: &Flyout, k: u8, label: &str, on: bool, y: &mut f32) {
    let t = *p.t;
    let hit = Hit::Toggle(k);
    let row = (8.0, *y, W - 8.0, *y + 40.0);
    p.button(hit, row, f);
    p.text(Font::Body, label, PAD, *y, W - PAD - 56.0, *y + 40.0, t.text, LINE);
    let (tx, ty) = (W - PAD - 40.0, *y + 10.0);
    let knob = if f.hot == hit { 6.0 } else { 5.0 };
    if on {
        p.round_rect(tx, ty, 40.0, 20.0, 10.0, t.accent, 1.0);
        p.circle(tx + 30.0, ty + 10.0, knob, t.on_accent);
    } else {
        p.stroke(tx, ty, 40.0, 20.0, 10.0, 1.0, t.text2);
        p.circle(tx + 10.0, ty + 10.0, knob, t.text2);
    }
    *y += 40.0;
}

fn footer(p: &mut Painter, s: &State, y: f32, settings_page: bool) -> f32 {
    let t = *p.t;
    let f = &s.fly;
    p.fill(0.0, y, W, y + 1000.0, t.footer);

    let b = (8.0, y + 8.0, 176.0, y + 44.0);
    p.button(Hit::DisplaySettings, b, f);
    p.glyph(Font::Icon, GLYPH_MONITOR, b.0 + 4.0, b.1, b.0 + 32.0, b.3, t.text);
    p.text(Font::Body, "Display settings", b.0 + 36.0, b.1, b.2, b.3, t.text, LINE);

    if settings_page {
        let q = (W - 8.0 - 84.0, y + 8.0, W - 8.0, y + 44.0);
        p.button(Hit::Quit, q, f);
        p.glyph(Font::IconSmall, GLYPH_POWER, q.0 + 6.0, q.1, q.0 + 30.0, q.3, t.text);
        p.text(Font::Body, "Quit", q.0 + 34.0, q.1, q.2, q.3, t.text, LINE);
    } else {
        let g = (W - 8.0 - 36.0, y + 8.0, W - 8.0, y + 44.0);
        p.button(Hit::Gear, g, f);
        p.glyph(Font::Icon, GLYPH_SETTINGS, g.0, g.1, g.2, g.3, t.text);
    }
    y + 52.0
}

/// Scales DIP coordinates and forwards to the canvas (or only records hit areas).
struct Painter<'a> {
    cv: Option<&'a mut Canvas>,
    k: f32,
    fonts: Option<&'a Fonts>,
    t: &'a Theme,
    items: Vec<(Hit, RECT)>,
}

type Box4 = (f32, f32, f32, f32);

impl Painter<'_> {
    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> RECT {
        let k = self.k;
        RECT {
            left: (x0 * k).round() as i32,
            top: (y0 * k).round() as i32,
            right: (x1 * k).round() as i32,
            bottom: (y1 * k).round() as i32,
        }
    }

    fn hit(&mut self, h: Hit, x0: f32, y0: f32, x1: f32, y1: f32) {
        let r = self.rect(x0, y0, x1, y1);
        self.items.push((h, r));
    }

    /// Hover / pressed background for a clickable area, and its hit rectangle.
    fn button(&mut self, h: Hit, b: Box4, f: &Flyout) {
        let alpha = if f.pressed == h && f.hot == h {
            0.035
        } else if f.hot == h {
            0.07
        } else {
            0.0
        };
        if alpha > 0.0 {
            let c = self.t.overlay;
            self.round_rect(b.0, b.1, b.2 - b.0, b.3 - b.1, 4.0, c, alpha);
        }
        self.hit(h, b.0, b.1, b.2, b.3);
    }

    fn fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgb) {
        let r = self.rect(x0, y0, x1, y1);
        if let Some(cv) = self.cv.as_deref_mut() {
            cv.fill_rect(r.left, r.top, r.right, r.bottom, c);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgb, alpha: f32) {
        let k = self.k;
        if let Some(cv) = self.cv.as_deref_mut() {
            cv.round_rect(x * k, y * k, w * k, h * k, r * k, 0.0, c, alpha);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, c: Rgb) {
        let k = self.k;
        if let Some(cv) = self.cv.as_deref_mut() {
            cv.round_rect(x * k, y * k, w * k, h * k, r * k, (width * k).max(1.0), c, 1.0);
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgb) {
        let k = self.k;
        if let Some(cv) = self.cv.as_deref_mut() {
            cv.circle(cx * k, cy * k, r * k, c, 1.0);
        }
    }

    fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, c: Rgb) {
        let k = self.k;
        if let Some(cv) = self.cv.as_deref_mut() {
            cv.ring(cx * k, cy * k, r * k, (width * k).max(1.0), c, 1.0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, font: Font, s: &str, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgb, flags: DRAW_TEXT_FORMAT) {
        let r = self.rect(x0, y0, x1, y1);
        if let (Some(cv), Some(fonts)) = (self.cv.as_deref_mut(), self.fonts) {
            cv.text(fonts.get(font), s, r, c, flags);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn glyph(&mut self, font: Font, g: char, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgb) {
        self.text(font, &g.to_string(), x0, y0, x1, y1, c, LINE_CENTER);
    }

    /// Text width in DIPs (0 while only laying out).
    fn text_width(&self, font: Font, s: &str) -> f32 {
        match (self.cv.as_deref(), self.fonts) {
            (Some(cv), Some(fonts)) => cv.text_width(fonts.get(font), s) as f32 / self.k,
            _ => 0.0,
        }
    }
}

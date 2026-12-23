//! The tray application: shared state, the hidden message window, tray menu,
//! global shortcuts, brightness keys and display refresh.
//!
//! Everything UI-related runs on one thread. State lives in a thread-local `RefCell`
//! and is only touched through [`with`]. Win32 calls that can synchronously dispatch
//! window messages back into our window procedures (showing, moving or activating
//! windows, menus, capture changes, tray calls into Explorer) are always made *outside*
//! of `with`, so state is never borrowed twice.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::Shell::{NIN_SELECT, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId, HICON, IDC_ARROW, KillTimer, LoadCursorW, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, MSG, PBT_APMRESUMEAUTOMATIC, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SM_CXSMICON, SM_MENUDROPALIGNMENT, SW_SHOWNORMAL, SetForegroundWindow, SetMenuDefaultItem,
    SetTimer, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_HOTKEY, WM_INPUT, WM_MBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_TIMER,
    WNDCLASSEXW, WNDPROC, WS_POPUP,
};
use windows::core::{PCSTR, PCWSTR, w};

use crate::display::{self, Backend, Display, Status};
use crate::flyout::{self, Flyout, Page};
use crate::gfx::{self, GLYPH_BRIGHTNESS};
use crate::keys::{self, BrightnessKey};
use crate::nightlight;
use crate::osd::{self, Osd};
use crate::settings::{self, Hotkey, Settings};
use crate::theme::{Rgb, Theme};
use crate::tray;
use crate::util::tick;
use crate::worker::{self, Kind};

pub const MAIN_CLASS: PCWSTR = w!("DisplayControl.Main");
/// wParam = [`Command`]; sent by a second instance or by `dcctl`.
pub const MSG_COMMAND: u32 = WM_APP + 3;
/// Posted (at most once until handled) when the number in the tray icon may need redrawing.
const MSG_ICON: u32 = WM_APP + 8;

/// `NIN_SELECT | NINF_KEY`: the icon was activated with the keyboard.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

const HOTKEY_UP: i32 = 1;
const HOTKEY_DOWN: i32 = 2;

const T_REENUM: usize = 1;
const T_REPEAT: usize = 3;
const T_TRIM: usize = 4;
const T_HOVER: usize = 5;

/// Commands another process can send to the running tray app.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Command {
    Toggle = 0,
    Open = 1,
    Settings = 2,
    Close = 3,
    Quit = 4,
    Refresh = 5,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Shortcut,
    BrightnessKeys,
    Wheel,
}

pub struct State {
    pub main: HWND,
    pub settings: Settings,
    pub theme: Theme,
    pub displays: Vec<Display>,
    pub autostart: bool,
    /// Windows Night light, as of the last time the flyout opened or we toggled it.
    pub night_light: bool,
    /// Whether each shortcut could be registered (false: another app owns it).
    pub hotkey_ok: [bool; 2],
    pub fly: Flyout,
    pub osd: Osd,
    last_enum: u64,
    tray_icon: Option<HICON>,
    /// The number drawn in the tray icon (None: the sun symbol).
    icon_value: Option<u32>,
    /// MSG_ICON is queued.
    icon_pending: bool,
    /// The display whose value the tray icon shows: the one changed last.
    icon_path: String,
    /// Held brightness key: +1 / -1, or 0.
    repeat: i32,
    repeat_until: u64,
    wheel: i32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Runs `f` with the app state. Returns `R::default()` if the state is unavailable
/// (never expected; it would mean a re-entrant borrow, which debug builds assert on).
pub fn with<R: Default>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f).unwrap_or_default(),
        Err(_) => {
            debug_assert!(false, "re-entrant state access");
            R::default()
        }
    })
}

pub fn main_hwnd() -> HWND {
    with(|s| s.main)
}

/// Sends a command to the running instance. Returns false if none is running.
pub fn send_command(cmd: Command) -> bool {
    unsafe {
        let Ok(hwnd) = FindWindowW(MAIN_CLASS, PCWSTR::null()) else { return false };
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid); // let it bring the flyout to the front
        PostMessageW(Some(hwnd), MSG_COMMAND, WPARAM(cmd as usize), LPARAM(0)).is_ok()
    }
}

pub fn register_class(hinst: HINSTANCE, name: PCWSTR, proc: WNDPROC) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc,
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// Entry point of the tray app. Returns the process exit code.
pub fn run() -> i32 {
    unsafe {
        // One instance per user session; starting it again just opens the flyout.
        let Ok(_instance) = CreateMutexW(None, true, w!("Local\\DisplayControl.SingleInstance")) else {
            return 1;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            send_command(Command::Open);
            return 0;
        }

        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        register_class(hinst, MAIN_CLASS, Some(main_proc));
        flyout::register(hinst);
        osd::register(hinst);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);

        let Ok(main) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            MAIN_CLASS,
            w!("DisplayControl"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return 1;
        };

        let settings = Settings::load();
        let theme = Theme::load(settings.dark);
        let state = State {
            main,
            settings,
            theme,
            displays: Vec::new(),
            autostart: settings::autostart_enabled(),
            night_light: false,
            hotkey_ok: [true; 2],
            fly: Flyout::create(hinst, &theme),
            osd: Osd::create(hinst, &theme),
            last_enum: 0,
            tray_icon: None,
            icon_value: None,
            icon_pending: false,
            icon_path: String::new(),
            repeat: 0,
            repeat_until: 0,
            wheel: 0,
        };
        STATE.with(|c| *c.borrow_mut() = Some(state));

        worker::set_notify(main);
        with(refresh_displays);
        update_tray_icon(IconUpdate::Add);
        apply_hotkeys();
        apply_brightness_keys();
        schedule_trim();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        keys::unhook();
        tray::end_hover();
        tray::remove(main);
        0
    }
}

extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            tray::MSG_TRAY => {
                on_tray(hwnd, (lp.0 & 0xFFFF) as u32, wp);
                LRESULT(0)
            }
            WM_HOTKEY => {
                match wp.0 as i32 {
                    HOTKEY_UP => step(1, Source::Shortcut),
                    HOTKEY_DOWN => step(-1, Source::Shortcut),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_INPUT => {
                if let Some(k) = keys::read_brightness_key(lp) {
                    on_brightness_key(hwnd, k);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            worker::MSG_RESULTS => {
                with(|s| {
                    for d in s.displays.iter_mut() {
                        let prev = d.clone();
                        merge_slow(d, Some(&prev));
                    }
                });
                flyout::redraw();
                update_tray_icon(IconUpdate::IfChanged);
                LRESULT(0)
            }
            MSG_ICON => {
                with(|s| s.icon_pending = false);
                update_tray_icon(IconUpdate::IfChanged);
                LRESULT(0)
            }
            MSG_COMMAND => {
                on_command(wp.0);
                LRESULT(0)
            }
            tray::MSG_TRAY_WHEEL => {
                on_tray_wheel(wp.0 as u16 as i16 as i32);
                LRESULT(0)
            }
            tray::MSG_TRAY_LEAVE => {
                tray::end_hover();
                let _ = KillTimer(Some(hwnd), T_HOVER);
                LRESULT(0)
            }
            WM_TIMER => {
                on_timer(hwnd, wp.0);
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                SetTimer(Some(hwnd), T_REENUM, 500, None);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SETTINGCHANGE => {
                if lparam_is(lp, "ImmersiveColorSet") {
                    apply_theme(); // light/dark mode or accent color changed
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_POWERBROADCAST => {
                if wp.0 as u32 == PBT_APMRESUMEAUTOMATIC {
                    // DDC/CI links often need reopening after sleep.
                    SetTimer(Some(hwnd), T_REENUM, 3000, None);
                }
                LRESULT(1)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            m if m != 0 && m == TASKBAR_CREATED.load(Relaxed) => {
                // Explorer restarted: put the icon back.
                update_tray_icon(IconUpdate::Add);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Compares a NUL-terminated string passed in an `LPARAM` without reading past its end.
fn lparam_is(lp: LPARAM, s: &str) -> bool {
    if lp.0 == 0 {
        return false;
    }
    let p = lp.0 as *const u16;
    let mut i = 0;
    for c in s.encode_utf16() {
        if unsafe { *p.add(i) } != c {
            return false;
        }
        i += 1;
    }
    unsafe { *p.add(i) == 0 }
}

fn on_tray(hwnd: HWND, event: u32, wp: WPARAM) {
    match event {
        NIN_SELECT | NIN_KEYSELECT => flyout::toggle(),
        WM_CONTEXTMENU => {
            let x = (wp.0 & 0xFFFF) as u16 as i16 as i32;
            let y = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            show_menu(x, y);
        }
        WM_MBUTTONUP => toggle_night_light(),
        WM_MOUSEMOVE => {
            let wanted = with(|s| s.settings.tray_scroll);
            if wanted && !tray::hovering() && tray::begin_hover(hwnd) {
                unsafe {
                    SetTimer(Some(hwnd), T_HOVER, 250, None);
                }
            }
        }
        _ => {}
    }
}

fn on_command(cmd: usize) {
    match cmd {
        x if x == Command::Toggle as usize => flyout::toggle(),
        x if x == Command::Open as usize => flyout::show(Page::Main),
        x if x == Command::Settings as usize => flyout::show(Page::Settings),
        x if x == Command::Close as usize => flyout::hide(),
        x if x == Command::Quit as usize => quit(),
        x if x == Command::Refresh as usize => {
            with(refresh_displays);
            worker::refresh_all();
            flyout::relayout();
        }
        _ => {}
    }
}

fn on_timer(hwnd: HWND, id: usize) {
    unsafe {
        match id {
            T_REENUM => {
                let _ = KillTimer(Some(hwnd), T_REENUM);
                with(refresh_displays);
                flyout::relayout();
                update_tray_icon(IconUpdate::Redraw); // the taskbar's DPI may have changed
            }
            T_REPEAT => {
                let dir = with(|s| if tick() < s.repeat_until { s.repeat } else { 0 });
                if dir == 0 {
                    let _ = KillTimer(Some(hwnd), T_REPEAT);
                } else {
                    step(dir, Source::BrightnessKeys);
                    SetTimer(Some(hwnd), T_REPEAT, 75, None);
                }
            }
            T_HOVER => {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                if !tray::hovering() || !tray::pointer_inside(p) {
                    tray::end_hover();
                    let _ = KillTimer(Some(hwnd), T_HOVER);
                }
            }
            T_TRIM => {
                let _ = KillTimer(Some(hwnd), T_TRIM);
                let idle = with(|s| {
                    let idle = !s.fly.visible && !s.osd.visible;
                    if idle {
                        s.fly.release();
                        s.osd.release();
                    }
                    idle
                });
                if idle {
                    // Hand back pages that were only needed while the UI was on screen.
                    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
            }
            _ => {}
        }
    }
}

// ---- Displays ----------------------------------------------------------------------------

/// Re-reads the display list (cheap: a few local calls) and syncs the worker.
pub fn refresh_displays(s: &mut State) {
    let old = std::mem::take(&mut s.displays);
    let mut list = display::enumerate();
    for d in list.iter_mut() {
        let prev = old.iter().find(|o| o.path == d.path);
        merge_slow(d, prev);
    }
    let slow: Vec<_> = list
        .iter()
        .filter_map(|d| match (d.internal, d.backend) {
            (true, _) => Some((d.path.clone(), d.hmon, Kind::Internal)),
            (false, Backend::Ddc) => Some((d.path.clone(), d.hmon, Kind::Ddc)),
            _ => None,
        })
        .collect();
    worker::sync(&slow);
    s.displays = list;
    s.last_enum = tick();
    s.fly.clamp_focus(s.displays.len());
    request_icon(s); // values may have changed elsewhere (Settings app, dcctl, HDR toggled)
}

/// Copies the worker's view of a DDC/CI or built-in display into `d`.
fn merge_slow(d: &mut Display, prev: Option<&Display>) {
    if !d.internal && d.backend != Backend::Ddc {
        return;
    }
    let Some(snap) = worker::snapshot(&d.path) else {
        if let Some(p) = prev.filter(|p| p.backend == d.backend) {
            d.status = p.status;
            d.value = p.value;
        }
        return;
    };
    d.status = snap.status;
    d.value = match prev {
        // A newer value is still being written: keep what the user sees.
        Some(p) if snap.pending && p.status == Status::Ready => p.value,
        _ => snap.value,
    };
    if d.internal && snap.status == Status::Unsupported && d.hdr {
        // No Windows brightness for this built-in panel; use SDR content brightness.
        d.backend = Backend::Sdr;
        match display::sdr_get(d.adapter, d.target) {
            Some(v) => {
                d.status = Status::Ready;
                d.value = v;
            }
            None => d.status = Status::Unsupported,
        }
    } else if d.internal {
        d.backend = Backend::Internal;
    }
}

/// Applies a brightness value to display `i`. Returns true if it changed.
pub fn set_value(s: &mut State, i: usize, value: u32) -> bool {
    let Some(d) = s.displays.get_mut(i) else { return false };
    let value = value.min(100);
    if d.status != Status::Ready || d.value == value {
        return false;
    }
    d.value = value;
    match d.backend {
        Backend::Sdr => {
            display::sdr_set(d.adapter, d.target, value);
        }
        Backend::Ddc | Backend::Internal => worker::set(&d.path, value),
    }
    if s.settings.tray_number {
        if s.icon_path != d.path {
            s.icon_path.clone_from(&d.path);
        }
        request_icon(s);
    }
    true
}

/// Queues one tray-icon update (when the number is shown); repeated calls before it runs
/// collapse into that one, so fast scrolling redraws the icon at most once per message.
fn request_icon(s: &mut State) {
    if s.settings.tray_number && !s.icon_pending {
        s.icon_pending = true;
        unsafe {
            let _ = PostMessageW(Some(s.main), MSG_ICON, WPARAM(0), LPARAM(0));
        }
    }
}

fn cursor_monitor() -> HMONITOR {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST)
    }
}

/// One shortcut / key press: `direction` × the configured step.
fn step(direction: i32, source: Source) {
    let amount = with(|s| s.settings.step as i32);
    adjust(direction * amount, source);
}

/// Changes brightness by `delta` on the targeted displays and shows the indicator.
fn adjust(delta: i32, source: Source) {
    let cursor = cursor_monitor();
    let indicator = with(|s| {
        if tick().saturating_sub(s.last_enum) > 2000 {
            refresh_displays(s); // pick up HDR being switched on/off
        }
        let mut shown: Option<(u32, HMONITOR)> = None;
        for i in 0..s.displays.len() {
            let d = &s.displays[i];
            if d.status != Status::Ready {
                continue;
            }
            // Windows already handles the brightness keys for built-in panels.
            if source == Source::BrightnessKeys && d.backend == Backend::Internal {
                continue;
            }
            if s.settings.pointer_only && d.hmon != cursor {
                continue;
            }
            let v = (d.value as i32 + delta).clamp(0, 100) as u32;
            let hmon = d.hmon;
            set_value(s, i, v);
            if shown.is_none() || hmon == cursor {
                shown = Some((v, hmon));
            }
        }
        if s.fly.visible {
            s.fly.invalidate();
            return None;
        }
        if s.settings.osd { shown } else { None }
    });
    if let Some((v, hmon)) = indicator {
        osd::show(v, hmon);
    }
}

fn on_brightness_key(hwnd: HWND, key: BrightnessKey) {
    match key {
        BrightnessKey::Up | BrightnessKey::Down => {
            let dir = if key == BrightnessKey::Up { 1 } else { -1 };
            let start = with(|s| {
                if !s.settings.brightness_keys || s.repeat == dir {
                    return false; // disabled, or the keyboard re-sent a held key
                }
                s.repeat = dir;
                s.repeat_until = tick() + 4000; // safety net if a release never arrives
                true
            });
            if start {
                step(dir, Source::BrightnessKeys);
                unsafe {
                    SetTimer(Some(hwnd), T_REPEAT, 400, None);
                }
            }
        }
        BrightnessKey::Released => {
            with(|s| s.repeat = 0);
            unsafe {
                let _ = KillTimer(Some(hwnd), T_REPEAT);
            }
        }
    }
}

fn on_tray_wheel(delta: i32) {
    let amount = with(|s| {
        s.wheel += delta;
        let n = s.wheel / 120; // whole notches; touchpads send fractions
        s.wheel -= n * 120;
        n * s.settings.step as i32
    });
    if amount != 0 {
        adjust(amount, Source::Wheel);
    }
}

// ---- Tray --------------------------------------------------------------------------------

/// The icon's tooltip. Deliberately static: a live value would cost a cross-process call
/// to Explorer on every brightness step (and lagged behind while scrolling). The flyout
/// and the on-screen indicator show the value instead.
fn tray_tip(scroll: bool) -> &'static str {
    if scroll {
        "DisplayControl\nClick or scroll to change brightness\nMiddle-click for Night light"
    } else {
        "DisplayControl\nClick to change brightness\nMiddle-click for Night light"
    }
}

/// Re-applies the tooltip after the "Scroll on the tray icon" setting changed.
pub fn apply_tray_tip() {
    let (main, scroll) = with(|s| (s.main, s.settings.tray_scroll));
    tray::set_tip(main, tray_tip(scroll));
}

/// The number the tray icon should show, or None for the sun symbol: the value of the
/// display changed last, else of the primary display, else of the first adjustable one.
fn icon_number(s: &State) -> Option<u32> {
    if !s.settings.tray_number {
        return None;
    }
    let ready = || s.displays.iter().filter(|d| d.status == Status::Ready);
    let primary = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    ready()
        .find(|d| d.path == s.icon_path)
        .or_else(|| ready().find(|d| d.hmon == primary))
        .or_else(|| ready().next())
        .map(|d| d.value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconUpdate {
    /// Register the icon with the shell (start-up, Explorer restarted).
    Add,
    /// Re-render it (theme or DPI changed).
    Redraw,
    /// Re-render only if the number it shows changed.
    IfChanged,
}

/// Renders the tray icon (sun symbol or number) for the current theme and DPI.
fn update_tray_icon(mode: IconUpdate) {
    let (main, dark, scroll, number, skip) = with(|s| {
        let n = icon_number(s);
        let skip = mode == IconUpdate::IfChanged && s.tray_icon.is_some() && s.icon_value == n;
        (s.main, s.theme.taskbar_dark, s.settings.tray_scroll, n, skip)
    });
    if skip {
        return;
    }
    let size = unsafe {
        let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let dpi = (gfx::monitor_scale(primary) * 96.0).round() as u32;
        GetSystemMetricsForDpi(SM_CXSMICON, dpi)
    };
    let color = if dark { Rgb(255, 255, 255) } else { Rgb(0x1A, 0x1A, 0x1A) };
    let icon = match number {
        Some(v) => gfx::number_icon(v, size, color),
        None => gfx::glyph_icon(GLYPH_BRIGHTNESS, size, color),
    };
    let Some(icon) = icon else { return };
    if mode == IconUpdate::Add {
        tray::add(main, icon, tray_tip(scroll));
    } else {
        tray::set_icon(main, icon);
    }
    let old = with(|s| {
        s.icon_value = number;
        s.tray_icon.replace(icon)
    });
    if let Some(old) = old {
        unsafe {
            let _ = DestroyIcon(old);
        }
    }
}

/// Re-applies the tray icon after the "Show brightness on the tray icon" setting changed.
pub fn apply_tray_icon() {
    update_tray_icon(IconUpdate::IfChanged);
}

/// Reloads the colours (the Dark mode setting, the taskbar mode or the accent changed) and repaints.
pub fn apply_theme() {
    let (fly, osd, theme) = with(|s| {
        s.theme = Theme::load(s.settings.dark);
        (s.fly.hwnd, s.osd.hwnd, s.theme)
    });
    gfx::style_popup(fly, theme.dark, theme.border);
    gfx::style_popup(osd, theme.dark, theme.border);
    update_tray_icon(IconUpdate::Redraw);
    flyout::redraw();
}

/// Uses the dark or light context-menu style to match the flyout.
fn set_menu_theme(dark: bool) {
    // uxtheme ordinals 135 (SetPreferredAppMode) and 136 (FlushMenuThemes); stable since 1903.
    type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemes = unsafe extern "system" fn();
    unsafe {
        let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let f: SetPreferredAppMode = std::mem::transmute(f);
            f(if dark { 2 } else { 3 }); // ForceDark / ForceLight
        }
        if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
            let f: FlushMenuThemes = std::mem::transmute(f);
            f();
        }
    }
}

fn show_menu(x: i32, y: i32) {
    let (main, autostart, dark) = with(|s| (s.main, s.autostart, s.theme.dark));
    set_menu_theme(dark);
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Brightness"));
        let night = if nightlight::get() == Some(true) { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, MF_STRING | night, 6, w!("Night light"));
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Settings"));
        let _ = AppendMenuW(menu, MF_STRING, 3, w!("Display settings"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let check = if autostart { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, MF_STRING | check, 4, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, 5, w!("Exit"));
        let _ = SetMenuDefaultItem(menu, 1, 0);

        let _ = SetForegroundWindow(main);
        let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
        let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_NONOTIFY | align;
        let cmd = TrackPopupMenuEx(menu, flags.0, x, y, main, None).0;
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(main), WM_NULL, WPARAM(0), LPARAM(0));

        match cmd {
            1 => flyout::show(Page::Main),
            2 => flyout::show(Page::Settings),
            3 => open_display_settings(),
            4 => toggle_autostart(),
            5 => quit(),
            6 => toggle_night_light(),
            _ => {}
        }
    }
}

// ---- Settings side effects ---------------------------------------------------------------

/// (Re)registers both global shortcuts; failures are shown in Settings.
pub fn apply_hotkeys() {
    let (main, up, down) = with(|s| (s.main, s.settings.up, s.settings.down));
    let register = |id: i32, h: Hotkey| unsafe {
        let _ = UnregisterHotKey(Some(main), id);
        !h.is_set() || RegisterHotKey(Some(main), id, HOT_KEY_MODIFIERS(h.mods), h.vk).is_ok()
    };
    let ok = [register(HOTKEY_UP, up), register(HOTKEY_DOWN, down)];
    with(|s| s.hotkey_ok = ok);
}

pub fn apply_brightness_keys() {
    let (main, on) = with(|s| (s.main, s.settings.brightness_keys));
    keys::listen_brightness_keys(main, on);
}

pub fn toggle_autostart() {
    let on = !settings::autostart_enabled();
    settings::set_autostart(on);
    with(|s| s.autostart = settings::autostart_enabled());
}

pub fn open_display_settings() {
    open_uri(w!("ms-settings:display"));
}

fn open_uri(uri: PCWSTR) {
    unsafe {
        ShellExecuteW(None, w!("open"), uri, None, None, SW_SHOWNORMAL);
    }
}

/// Switches Windows Night light on or off. If Windows has no state for it yet (it was never
/// used on this PC), opens its settings page instead, where it can be turned on once.
pub fn toggle_night_light() {
    match nightlight::toggle() {
        Some(on) => with(|s| {
            s.night_light = on;
            s.fly.invalidate();
        }),
        None => open_uri(w!("ms-settings:nightlight")),
    }
}

pub fn quit() {
    unsafe {
        let _ = PostMessageW(Some(main_hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Frees UI resources and trims memory a few seconds after the UI disappears.
pub fn schedule_trim() {
    unsafe {
        SetTimer(Some(main_hwnd()), T_TRIM, 3000, None);
    }
}

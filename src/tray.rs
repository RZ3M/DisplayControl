//! The notification-area (tray) icon, plus "scroll over the icon to change brightness".
//!
//! Scrolling needs a low-level mouse hook, which would add a little latency to every
//! mouse event system-wide if it were always installed. So it only exists while the
//! pointer is over our icon: installed on the icon's first mouse-move notification,
//! removed as soon as the pointer leaves.

use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HHOOK, HICON, MSLLHOOKSTRUCT, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
    WM_APP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
};

use crate::util::contains;

const ID: u32 = 1;
/// Tray callback message (`NOTIFYICON_VERSION_4` layout).
pub const MSG_TRAY: u32 = WM_APP + 1;
/// wParam = wheel delta (signed 16-bit).
pub const MSG_TRAY_WHEEL: u32 = WM_APP + 6;
pub const MSG_TRAY_LEAVE: u32 = WM_APP + 7;

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: ID, ..Default::default() }
}

fn copy_tip(dst: &mut [u16; 128], tip: &str) {
    let n = tip.encode_utf16().take(127).enumerate().map(|(i, c)| dst[i] = c).count();
    dst[n] = 0;
}

pub fn add(hwnd: HWND, icon: HICON, tip: &str) -> bool {
    let mut d = data(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    d.uCallbackMessage = MSG_TRAY;
    d.hIcon = icon;
    copy_tip(&mut d.szTip, tip);
    unsafe {
        let ok = Shell_NotifyIconW(NIM_ADD, &d).as_bool();
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
        ok
    }
}

pub fn set_icon(hwnd: HWND, icon: HICON) {
    let mut d = data(hwnd);
    d.uFlags = NIF_ICON;
    d.hIcon = icon;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

pub fn set_tip(hwnd: HWND, tip: &str) {
    let mut d = data(hwnd);
    d.uFlags = NIF_TIP | NIF_SHOWTIP;
    copy_tip(&mut d.szTip, tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

pub fn remove(hwnd: HWND) {
    let d = data(hwnd);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &d);
    }
}

/// Screen rectangle of the icon (in the taskbar or the overflow flyout).
pub fn icon_rect(hwnd: HWND) -> Option<RECT> {
    let id = NOTIFYICONIDENTIFIER { cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: hwnd, uID: ID, ..Default::default() };
    unsafe { Shell_NotifyIconGetRect(&id).ok() }
}

// ---- Hover wheel hook ----------------------------------------------------------------------

static HOOK: AtomicIsize = AtomicIsize::new(0);
static TARGET: AtomicIsize = AtomicIsize::new(0);
static RECT_LT: AtomicIsize = AtomicIsize::new(0);
static RECT_RB: AtomicIsize = AtomicIsize::new(0);

fn pack(x: i32, y: i32) -> isize {
    ((x as i64) << 32 | (y as u32 as i64)) as isize
}

fn unpack(v: isize) -> (i32, i32) {
    (((v as i64) >> 32) as i32, v as i64 as i32)
}

fn hover_rect() -> RECT {
    let (l, t) = unpack(RECT_LT.load(Relaxed));
    let (r, b) = unpack(RECT_RB.load(Relaxed));
    RECT { left: l, top: t, right: r, bottom: b }
}

fn post(msg: u32, w: usize) {
    let t = TARGET.load(Relaxed);
    unsafe {
        let _ = PostMessageW(Some(HWND(t as *mut _)), msg, WPARAM(w), LPARAM(0));
    }
}

extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let m = &*(lp.0 as *const MSLLHOOKSTRUCT);
            let inside = point_in(&hover_rect(), m.pt);
            match wp.0 as u32 {
                WM_MOUSEMOVE if !inside => post(MSG_TRAY_LEAVE, 0),
                WM_MOUSEWHEEL if inside => {
                    post(MSG_TRAY_WHEEL, (m.mouseData >> 16) as u16 as usize);
                    return LRESULT(1);
                }
                _ => {}
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

fn point_in(r: &RECT, p: POINT) -> bool {
    contains(r, p.x, p.y)
}

/// Starts watching the wheel while the pointer is over the icon. Returns false if the
/// hook is already active or the icon rectangle is unknown.
pub fn begin_hover(target: HWND) -> bool {
    if HOOK.load(Relaxed) != 0 {
        return false;
    }
    let Some(mut r) = icon_rect(target) else { return false };
    // A couple of pixels of slack so tiny jitter at the edge doesn't end the hover.
    r.left -= 2;
    r.top -= 2;
    r.right += 2;
    r.bottom += 2;
    RECT_LT.store(pack(r.left, r.top), Relaxed);
    RECT_RB.store(pack(r.right, r.bottom), Relaxed);
    TARGET.store(target.0 as isize, Relaxed);
    unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| m.into());
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0) {
            Ok(h) => {
                HOOK.store(h.0 as isize, Relaxed);
                true
            }
            Err(_) => false,
        }
    }
}

pub fn hovering() -> bool {
    HOOK.load(Relaxed) != 0
}

/// True when the pointer is still over the icon (used by a safety timer).
pub fn pointer_inside(p: POINT) -> bool {
    point_in(&hover_rect(), p)
}

pub fn end_hover() {
    let h = HOOK.swap(0, Relaxed);
    if h != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(h as *mut _));
        }
    }
}

//! Keyboard handling:
//!
//! * readable names for shortcuts ("Win + Alt + Page Up"),
//! * recording a new shortcut with a temporary low-level keyboard hook (so combinations
//!   with the Windows key work too; the hook exists only while recording),
//! * the keyboard's dedicated Brightness Up / Down keys. Those are HID "Consumer Control"
//!   usages 0x6F / 0x70, not normal keys, so they arrive through Raw Input.

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, AtomicU8, AtomicU32, Ordering::Relaxed};

use windows::Win32::Devices::HumanInterfaceDevice::{HidP_GetUsages, HidP_Input, HIDP_STATUS_SUCCESS, PHIDP_PREPARSED_DATA};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK,
    RIDEV_REMOVE, RIDI_PREPARSEDDATA, RID_INPUT, RIM_TYPEHID, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HHOOK, KBDLLHOOKSTRUCT, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_APP, WM_KEYDOWN, WM_SYSKEYDOWN,
};

use crate::settings::{Hotkey, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};

pub const VK_BACK: u32 = 0x08;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_DELETE: u32 = 0x2E;

/// Posted to the recording window: wParam = modifier flags, lParam = virtual key.
pub const MSG_CAPTURED: u32 = WM_APP + 4;
/// Posted when the recording hook can be removed.
pub const MSG_UNHOOK: u32 = WM_APP + 5;

// ---- Names -------------------------------------------------------------------------------

pub fn hotkey_label(h: Hotkey) -> String {
    if !h.is_set() {
        return "Not set".into();
    }
    let mut parts: Vec<String> = Vec::new();
    for (flag, name) in [(MOD_WIN, "Win"), (MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift")] {
        if h.mods & flag != 0 {
            parts.push(name.into());
        }
    }
    parts.push(key_name(h.vk));
    parts.join(" + ")
}

pub fn key_name(vk: u32) -> String {
    let fixed = match vk {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x13 => "Pause",
        0x1B => "Esc",
        0x20 => "Space",
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x2C => "Print Screen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x5D => "Menu",
        0x6A => "Num *",
        0x6B => "Num +",
        0x6D => "Num -",
        0x6E => "Num .",
        0x6F => "Num /",
        0x91 => "Scroll Lock",
        0xA6 => "Browser Back",
        0xA7 => "Browser Forward",
        0xA8 => "Browser Refresh",
        0xA9 => "Browser Stop",
        0xAA => "Browser Search",
        0xAB => "Browser Favorites",
        0xAC => "Browser Home",
        0xAD => "Mute",
        0xAE => "Volume Down",
        0xAF => "Volume Up",
        0xB0 => "Next Track",
        0xB1 => "Previous Track",
        0xB2 => "Stop",
        0xB3 => "Play/Pause",
        0xB4 => "Mail",
        0xB5 => "Media",
        0xB6 => "App 1",
        0xB7 => "App 2",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.into();
    }
    match vk {
        0x60..=0x69 => return format!("Num {}", vk - 0x60),
        0x70..=0x87 => return format!("F{}", vk - 0x6F),
        _ => {}
    }
    unsafe {
        let sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
        if sc != 0 {
            let mut buf = [0u16; 64];
            let n = GetKeyNameTextW((sc << 16) as i32, &mut buf);
            if n > 0 {
                return String::from_utf16_lossy(&buf[..n as usize]);
            }
        }
    }
    format!("Key {vk:#04X}")
}

/// Plain typing keys must be combined with a modifier, or binding them would steal them
/// from every app. Function keys and media/browser/launch keys may be used alone.
pub fn needs_modifier(vk: u32) -> bool {
    !matches!(vk, 0x13 | 0x91 | 0x70..=0x87 | 0xA6..=0xB7)
}

// ---- Recording a shortcut ------------------------------------------------------------------

static HOOK: AtomicIsize = AtomicIsize::new(0);
static TARGET: AtomicIsize = AtomicIsize::new(0);
/// 0 = off, 1 = recording, 2 = waiting for held modifiers to be released.
static PHASE: AtomicU8 = AtomicU8::new(0);
/// Physical modifier keys pressed during recording (left/right tracked separately).
static HELD: AtomicU32 = AtomicU32::new(0);

fn modifier_bit(vk: u32) -> Option<(u32, u32)> {
    // (physical bit, RegisterHotKey flag)
    Some(match vk {
        0x5B => (1 << 0, MOD_WIN),
        0x5C => (1 << 1, MOD_WIN),
        0xA2 | 0x11 => (1 << 2, MOD_CONTROL),
        0xA3 => (1 << 3, MOD_CONTROL),
        0xA4 | 0x12 => (1 << 4, MOD_ALT),
        0xA5 => (1 << 5, MOD_ALT),
        0xA0 | 0x10 => (1 << 6, MOD_SHIFT),
        0xA1 => (1 << 7, MOD_SHIFT),
        _ => return None,
    })
}

fn held_mods(held: u32) -> u32 {
    let mut m = 0;
    if held & 0b0000_0011 != 0 {
        m |= MOD_WIN;
    }
    if held & 0b0000_1100 != 0 {
        m |= MOD_CONTROL;
    }
    if held & 0b0011_0000 != 0 {
        m |= MOD_ALT;
    }
    if held & 0b1100_0000 != 0 {
        m |= MOD_SHIFT;
    }
    m
}

fn post(msg: u32, w: usize, l: isize) {
    let t = TARGET.load(Relaxed);
    if t != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(t as *mut _)), msg, WPARAM(w), LPARAM(l));
        }
    }
}

extern "system" fn keyboard_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code < 0 {
            return CallNextHookEx(None, code, wp, lp);
        }
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        let vk = k.vkCode;
        let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let phase = PHASE.load(Relaxed);

        if let Some((bit, _)) = modifier_bit(vk) {
            let held = HELD.load(Relaxed);
            if down {
                if phase == 1 {
                    HELD.store(held | bit, Relaxed);
                    return LRESULT(1); // keep e.g. the Start menu from opening on Win
                }
            } else if held & bit != 0 {
                let left = held & !bit;
                HELD.store(left, Relaxed);
                if phase == 2 && left == 0 {
                    post(MSG_UNHOOK, 0, 0);
                }
                return LRESULT(1); // its key-down was swallowed, so swallow the key-up too
            }
            return CallNextHookEx(None, code, wp, lp);
        }

        if phase != 1 {
            return CallNextHookEx(None, code, wp, lp);
        }
        if down {
            let held = HELD.load(Relaxed);
            post(MSG_CAPTURED, held_mods(held) as usize, vk as isize);
            PHASE.store(2, Relaxed);
            if held == 0 {
                post(MSG_UNHOOK, 0, 0);
            }
        }
        LRESULT(1)
    }
}

/// Starts recording: the next key combination is posted to `target` as `MSG_CAPTURED`.
pub fn begin_capture(target: HWND) -> bool {
    TARGET.store(target.0 as isize, Relaxed);
    if HOOK.load(Relaxed) != 0 {
        PHASE.store(1, Relaxed);
        return true;
    }
    HELD.store(0, Relaxed);
    PHASE.store(1, Relaxed);
    unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| m.into());
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0) {
            Ok(h) => {
                HOOK.store(h.0 as isize, Relaxed);
                true
            }
            Err(_) => {
                PHASE.store(0, Relaxed);
                false
            }
        }
    }
}

/// Stops recording. The hook stays until held modifier keys are released.
pub fn cancel_capture() {
    if PHASE.load(Relaxed) == 1 {
        PHASE.store(2, Relaxed);
        if HELD.load(Relaxed) == 0 {
            unhook();
        }
    }
}

pub fn capturing() -> bool {
    PHASE.load(Relaxed) == 1
}

/// Removes the recording hook (on `MSG_UNHOOK` or at exit).
pub fn unhook() {
    let h = HOOK.swap(0, Relaxed);
    if h != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(h as *mut _));
        }
    }
    PHASE.store(0, Relaxed);
    HELD.store(0, Relaxed);
}

// ---- Brightness Up / Down keys (Raw Input, HID consumer page) -----------------------------

const USAGE_PAGE_CONSUMER: u16 = 0x0C;
const USAGE_CONSUMER_CONTROL: u16 = 0x01;
const USAGE_BRIGHTNESS_UP: u16 = 0x6F;
const USAGE_BRIGHTNESS_DOWN: u16 = 0x70;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BrightnessKey {
    Up,
    Down,
    Released,
}

/// Subscribes `hwnd` to consumer-control input from every keyboard, in the background.
/// This is shared access: media keys keep working everywhere else.
pub fn listen_brightness_keys(hwnd: HWND, on: bool) -> bool {
    let rid = RAWINPUTDEVICE {
        usUsagePage: USAGE_PAGE_CONSUMER,
        usUsage: USAGE_CONSUMER_CONTROL,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd } else { HWND::default() },
    };
    unsafe { RegisterRawInputDevices(&[rid], size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}

thread_local! {
    /// HID report descriptors ("preparsed data") per device, fetched once.
    static PREPARSED: RefCell<Vec<(isize, Vec<u64>)>> = const { RefCell::new(Vec::new()) };
}

fn with_preparsed<R>(device: HANDLE, f: impl FnOnce(PHIDP_PREPARSED_DATA) -> R) -> Option<R> {
    PREPARSED.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = device.0 as isize;
        if !cache.iter().any(|(k, _)| *k == key) {
            unsafe {
                let mut size = 0u32;
                GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, None, &mut size);
                if size == 0 {
                    return None;
                }
                let mut buf = vec![0u64; (size as usize).div_ceil(8)];
                let got = GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, Some(buf.as_mut_ptr() as *mut _), &mut size);
                if got == u32::MAX || got == 0 {
                    return None;
                }
                if cache.len() >= 16 {
                    cache.remove(0);
                }
                cache.push((key, buf));
            }
        }
        let (_, buf) = cache.iter().find(|(k, _)| *k == key)?;
        Some(f(PHIDP_PREPARSED_DATA(buf.as_ptr() as isize)))
    })
}

/// Decodes a `WM_INPUT` message. `None` when it isn't about the brightness keys' state.
pub fn read_brightness_key(lp: LPARAM) -> Option<BrightnessKey> {
    unsafe {
        let h = HRAWINPUT(lp.0 as *mut _);
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let mut size = 0u32;
        GetRawInputData(h, RID_INPUT, None, &mut size, header);
        if size == 0 || size > 64 * 1024 {
            return None;
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        if GetRawInputData(h, RID_INPUT, Some(buf.as_mut_ptr() as *mut _), &mut size, header) != size {
            return None;
        }
        let raw = &*(buf.as_ptr() as *const RAWINPUT);
        if raw.header.dwType != RIM_TYPEHID.0 {
            return None;
        }
        let hid = &raw.data.hid;
        let (len, count) = (hid.dwSizeHid as usize, hid.dwCount as usize);
        let start = hid.bRawData.as_ptr();
        let end = (buf.as_ptr() as *const u8).add(buf.len() * 8);
        if len == 0 || start.add(len * count) > end {
            return None;
        }

        with_preparsed(raw.header.hDevice, |pp| {
            let mut state = None;
            for i in 0..count {
                let mut report = std::slice::from_raw_parts(start.add(i * len), len).to_vec();
                let mut usages = [0u16; 32];
                let mut n = usages.len() as u32;
                let st = HidP_GetUsages(HidP_Input, USAGE_PAGE_CONSUMER, None, usages.as_mut_ptr(), &mut n, pp, &mut report);
                if st != HIDP_STATUS_SUCCESS {
                    continue; // a report without consumer buttons (other report ID)
                }
                let pressed = &usages[..n as usize];
                state = Some(if pressed.contains(&USAGE_BRIGHTNESS_UP) {
                    BrightnessKey::Up
                } else if pressed.contains(&USAGE_BRIGHTNESS_DOWN) {
                    BrightnessKey::Down
                } else {
                    BrightnessKey::Released
                });
            }
            state
        })
        .flatten()
    }
}

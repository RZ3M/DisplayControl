//! User settings, stored as DWORDs under `HKCU\Software\DisplayControl`,
//! plus the "Start with Windows" entry under `HKCU\...\Run`.

use std::ffi::c_void;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{PCWSTR, w};

use crate::util::wide;

pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

const VK_PRIOR: u32 = 0x21; // Page Up
const VK_NEXT: u32 = 0x22; // Page Down

/// A global shortcut: `RegisterHotKey` modifier flags plus a virtual-key code (0 = unbound).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

impl Hotkey {
    pub const NONE: Hotkey = Hotkey { mods: 0, vk: 0 };

    pub fn is_set(self) -> bool {
        self.vk != 0
    }

    fn pack(self) -> u32 {
        (self.mods << 16) | (self.vk & 0xFFFF)
    }

    fn unpack(v: u32) -> Hotkey {
        Hotkey { mods: v >> 16, vk: v & 0xFFFF }
    }
}


#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub up: Hotkey,
    pub down: Hotkey,
    /// Percentage points per shortcut press, brightness-key press and mouse-wheel notch (1..=25).
    pub step: u32,
    /// Shortcuts only change the display under the mouse pointer (otherwise: all displays).
    pub pointer_only: bool,
    /// React to the keyboard's own Brightness Up / Down keys (HID consumer usages 0x6F / 0x70).
    pub brightness_keys: bool,
    /// Mouse wheel over the tray icon changes brightness.
    pub tray_scroll: bool,
    /// Draw the brightness value (under a small sun) as the tray icon instead of the sun symbol.
    pub tray_number: bool,
    /// Show the small on-screen indicator when brightness changes from a shortcut.
    pub osd: bool,
    /// Dark flyout, settings page, indicator and menu (otherwise light). Independent of the
    /// Windows light/dark settings, which can differ between the taskbar and apps.
    pub dark: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            up: Hotkey { mods: MOD_WIN | MOD_ALT, vk: VK_PRIOR },
            down: Hotkey { mods: MOD_WIN | MOD_ALT, vk: VK_NEXT },
            step: 5,
            pointer_only: false,
            brightness_keys: true,
            tray_scroll: true,
            tray_number: false,
            osd: true,
            dark: true,
        }
    }
}

const KEY: PCWSTR = w!("Software\\DisplayControl");
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("DisplayControl");

/// Reads a DWORD from `HKCU\<key>`.
pub fn get_dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    (r == ERROR_SUCCESS).then_some(v)
}

/// Reads a REG_BINARY value from `HKCU\<key>` into `buf`; returns the byte count.
pub fn get_binary(key: PCWSTR, name: PCWSTR, buf: &mut [u8]) -> Option<usize> {
    let mut size = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    (r == ERROR_SUCCESS).then_some(size as usize)
}

fn set_dword(name: PCWSTR, v: u32) {
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            KEY,
            name,
            REG_DWORD.0,
            Some(&v as *const u32 as *const c_void),
            4,
        );
    }
}

impl Settings {
    pub fn load() -> Settings {
        let d = Settings::default();
        let b = |name, def: bool| get_dword(KEY, name).map_or(def, |v| v != 0);
        Settings {
            up: get_dword(KEY, w!("HotkeyUp")).map_or(d.up, Hotkey::unpack),
            down: get_dword(KEY, w!("HotkeyDown")).map_or(d.down, Hotkey::unpack),
            step: get_dword(KEY, w!("Step")).unwrap_or(d.step).clamp(1, 25),
            pointer_only: b(w!("PointerOnly"), d.pointer_only),
            brightness_keys: b(w!("BrightnessKeys"), d.brightness_keys),
            tray_scroll: b(w!("TrayScroll"), d.tray_scroll),
            tray_number: b(w!("TrayNumber"), d.tray_number),
            osd: b(w!("Osd"), d.osd),
            dark: b(w!("DarkMode"), d.dark),
        }
    }

    pub fn save(&self) {
        set_dword(w!("HotkeyUp"), self.up.pack());
        set_dword(w!("HotkeyDown"), self.down.pack());
        set_dword(w!("Step"), self.step);
        set_dword(w!("PointerOnly"), self.pointer_only as u32);
        set_dword(w!("BrightnessKeys"), self.brightness_keys as u32);
        set_dword(w!("TrayScroll"), self.tray_scroll as u32);
        set_dword(w!("TrayNumber"), self.tray_number as u32);
        set_dword(w!("Osd"), self.osd as u32);
        set_dword(w!("DarkMode"), self.dark as u32);
    }
}

/// True when a "Start with Windows" entry exists for DisplayControl.
pub fn autostart_enabled() -> bool {
    let mut size = 0u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, Some(&mut size))
    };
    r == ERROR_SUCCESS
}

/// Adds or removes the "Start with Windows" entry, pointing at the running executable.
pub fn set_autostart(on: bool) -> bool {
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return false };
            let cmd = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(cmd.as_ptr() as *const c_void),
                (cmd.len() * 2) as u32,
            ) == ERROR_SUCCESS
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) == ERROR_SUCCESS
        }
    }
}

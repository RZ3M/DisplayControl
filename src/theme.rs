//! Colors that match the Windows 11 Quick Settings flyout, following the user's
//! light/dark app mode and accent color.

use windows::Win32::Foundation::COLORREF;
use windows::core::w;

use crate::settings::{get_binary, get_dword};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(v: u32) -> Rgb {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    pub fn colorref(self) -> COLORREF {
        COLORREF(self.0 as u32 | (self.1 as u32) << 8 | (self.2 as u32) << 16)
    }

    /// Pixel value for a 32-bit top-down DIB (0xAARRGGBB, opaque).
    pub fn bgra(self) -> u32 {
        0xFF00_0000 | (self.0 as u32) << 16 | (self.1 as u32) << 8 | self.2 as u32
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Theme {
    /// The app's own windows (flyout, settings, indicator, menu) are dark: follows
    /// *Settings › Personalization › Colors › Choose your default app mode*.
    pub dark: bool,
    /// The taskbar is dark (*Choose your default Windows mode*), so the tray icon is white.
    pub taskbar_dark: bool,
    pub bg: Rgb,
    pub footer: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub text2: Rgb,
    pub text3: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    pub track: Rgb,
    pub thumb: Rgb,
    pub thumb_border: Rgb,
    pub control: Rgb,
    pub control_border: Rgb,
    /// Color blended at low opacity for hover / pressed states.
    pub overlay: Rgb,
    pub error: Rgb,
}

const PERSONALIZE: windows::core::PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const ACCENT: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent");

/// Whether the taskbar / Start / Quick Settings use the light theme ("Windows mode").
fn system_light() -> bool {
    get_dword(PERSONALIZE, w!("SystemUsesLightTheme")).is_some_and(|v| v != 0)
}

/// Whether apps use the light theme ("app mode"). Windows treats a missing value as light.
fn apps_light() -> bool {
    get_dword(PERSONALIZE, w!("AppsUseLightTheme")).is_none_or(|v| v != 0)
}

/// Windows 11 uses AccentLight2 for controls in dark mode and AccentDark1 in light mode.
fn accent(dark: bool) -> Rgb {
    let mut pal = [0u8; 32];
    if get_binary(ACCENT, w!("AccentPalette"), &mut pal) == Some(32) {
        let i = if dark { 1 } else { 4 } * 4;
        return Rgb(pal[i], pal[i + 1], pal[i + 2]);
    }
    if dark { Rgb::hex(0x4CC2FF) } else { Rgb::hex(0x005FB8) }
}

impl Theme {
    pub fn load() -> Theme {
        let dark = !apps_light();
        let taskbar_dark = !system_light();
        let accent = accent(dark);
        if dark {
            Theme {
                dark,
                taskbar_dark,
                bg: Rgb::hex(0x242424),
                footer: Rgb::hex(0x1C1C1C),
                border: Rgb::hex(0x3A3A3A),
                text: Rgb::hex(0xFFFFFF),
                text2: Rgb::hex(0xC8C8C8),
                text3: Rgb::hex(0x8A8A8A),
                accent,
                on_accent: Rgb::hex(0x000000),
                track: Rgb::hex(0x9B9B9B),
                thumb: Rgb::hex(0x454545),
                thumb_border: Rgb::hex(0x525252),
                control: Rgb::hex(0x2E2E2E),
                control_border: Rgb::hex(0x3C3C3C),
                overlay: Rgb::hex(0xFFFFFF),
                error: Rgb::hex(0xFF99A4),
            }
        } else {
            Theme {
                dark,
                taskbar_dark,
                bg: Rgb::hex(0xF3F3F3),
                footer: Rgb::hex(0xEAEAEA),
                border: Rgb::hex(0xD4D4D4),
                text: Rgb::hex(0x1B1B1B),
                text2: Rgb::hex(0x5C5C5C),
                text3: Rgb::hex(0x8C8C8C),
                accent,
                on_accent: Rgb::hex(0xFFFFFF),
                track: Rgb::hex(0x868686),
                thumb: Rgb::hex(0xFFFFFF),
                thumb_border: Rgb::hex(0xD0D0D0),
                control: Rgb::hex(0xFBFBFB),
                control_border: Rgb::hex(0xDCDCDC),
                overlay: Rgb::hex(0x000000),
                error: Rgb::hex(0xC42B1C),
            }
        }
    }
}

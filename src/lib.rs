//! DisplayControl: a tiny Windows 11 tray app for display brightness.
//!
//! * HDR displays: changes "SDR content brightness" (the SDR white level), the same
//!   setting as Settings > System > Display > HDR.
//! * External monitors in SDR mode: DDC/CI brightness (VCP 0x10).
//! * Built-in laptop panels: the Windows (WMI) brightness.
//!
//! The library holds everything; `DisplayControl.exe` (tray app) and `dcctl.exe`
//! (command line) are thin binaries on top of it.

pub mod app;
pub mod ddc;
pub mod display;
pub mod flyout;
pub mod gfx;
pub mod keys;
pub mod nightlight;
pub mod osd;
pub mod settings;
pub mod theme;
pub mod tray;
pub mod util;
pub mod wmi;
pub mod worker;

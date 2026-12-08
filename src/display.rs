//! Display enumeration and the HDR "SDR content brightness" backend.
//!
//! Every active display path is read with `QueryDisplayConfig`. For each one we decide
//! which brightness backend applies:
//!
//! * **Sdr**: HDR is on. Brightness is the "SDR content brightness" from
//!   Settings > System > Display > HDR, i.e. the SDR white level. It is read with the
//!   documented `DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL` and written with the
//!   undocumented `DISPLAYCONFIG_DEVICE_INFO_SET_SDR_WHITE_LEVEL` (0xFFFFFFEE), the same
//!   call the Settings app makes. Windows stores the value, so it survives reboots.
//! * **Ddc**: an external monitor in SDR mode. Brightness is VCP code 0x10 over DDC/CI.
//! * **Internal**: a built-in laptop panel, through the WMI brightness provider.

use std::mem::size_of;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, LUID, RECT};
use windows::Win32::Graphics::Gdi::{
    DISPLAYCONFIG_PATH_ACTIVE, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::core::BOOL;

use crate::util::from_wide;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    Sdr,
    Ddc,
    Internal,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Ready,
    Probing,
    Unsupported,
}

#[derive(Clone, Debug)]
pub struct Display {
    /// Friendly name from EDID, e.g. "AW3226Q".
    pub name: String,
    /// Monitor device interface path; a stable key for the physical monitor.
    pub path: String,
    pub adapter: LUID,
    pub target: u32,
    pub hmon: HMONITOR,
    pub rc_monitor: RECT,
    pub rc_work: RECT,
    pub internal: bool,
    pub hdr: bool,
    pub backend: Backend,
    pub status: Status,
    /// Brightness 0..=100. For HDR this is the same number the Settings slider shows.
    pub value: u32,
}

impl Display {
    /// SDR white level in nits for HDR displays (80..=480).
    pub fn nits(&self) -> u32 {
        value_to_nits(self.value)
    }
}

// ---- SDR white level -------------------------------------------------------------------

const DISPLAYCONFIG_DEVICE_INFO_SET_SDR_WHITE_LEVEL: DISPLAYCONFIG_DEVICE_INFO_TYPE =
    DISPLAYCONFIG_DEVICE_INFO_TYPE(0xFFFF_FFEE_u32 as i32);

/// Undocumented input for `DisplayConfigSetDeviceInfo` (28 bytes with padding).
#[repr(C)]
struct SetSdrWhiteLevel {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    /// 1000 == 80 nits.
    sdr_white_level: u32,
    /// Must be 1 for the change to be applied.
    final_value: u8,
}

/// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2` (Windows 11 24H2+, wingdi.h of SDK 26100),
/// declared here because the `windows` crate's metadata predates it.
const DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE =
    DISPLAYCONFIG_DEVICE_INFO_TYPE(15);
const DISPLAYCONFIG_ADVANCED_COLOR_MODE_HDR: i32 = 2;

#[repr(C)]
struct AdvancedColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    color_encoding: i32,
    bits_per_color_channel: u32,
    active_color_mode: i32,
}

/// The Settings slider maps 0..=100 to 80..=480 nits in 4-nit steps.
pub fn value_to_nits(v: u32) -> u32 {
    80 + 4 * v.min(100)
}

fn level_to_value(level: u32) -> u32 {
    let nits = level as f32 * 80.0 / 1000.0;
    ((nits - 80.0) / 4.0).round().clamp(0.0, 100.0) as u32
}

fn header(kind: DISPLAYCONFIG_DEVICE_INFO_TYPE, size: usize, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size as u32, adapterId: adapter, id }
}

/// Current SDR content brightness (0..=100) of an HDR display.
pub fn sdr_get(adapter: LUID, target: u32) -> Option<u32> {
    let mut p = DISPLAYCONFIG_SDR_WHITE_LEVEL {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(),
            adapter,
            target,
        ),
        SDRWhiteLevel: 0,
    };
    let r = unsafe { DisplayConfigGetDeviceInfo(&mut p.header) };
    (r == ERROR_SUCCESS.0 as i32 && p.SDRWhiteLevel >= 1000).then(|| level_to_value(p.SDRWhiteLevel))
}

/// Sets SDR content brightness (0..=100) of an HDR display.
pub fn sdr_set(adapter: LUID, target: u32, value: u32) -> bool {
    let p = SetSdrWhiteLevel {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_SET_SDR_WHITE_LEVEL,
            size_of::<SetSdrWhiteLevel>(),
            adapter,
            target,
        ),
        sdr_white_level: 1000 + 50 * value.min(100),
        final_value: 1,
    };
    unsafe { DisplayConfigSetDeviceInfo(&p.header) == ERROR_SUCCESS.0 as i32 }
}

/// True when the display is in HDR mode (not SDR, and not the "WCG" mode that
/// Auto Color Management uses on SDR panels).
fn hdr_active(adapter: LUID, target: u32) -> bool {
    unsafe {
        let mut i2: AdvancedColorInfo2 = std::mem::zeroed();
        i2.header = header(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2,
            size_of::<AdvancedColorInfo2>(),
            adapter,
            target,
        );
        if DisplayConfigGetDeviceInfo(&mut i2.header) == ERROR_SUCCESS.0 as i32 {
            return i2.active_color_mode == DISPLAYCONFIG_ADVANCED_COLOR_MODE_HDR;
        }
        // Older builds: advancedColorEnabled (bit 1) and not wideColorEnforced (bit 2).
        let mut i1: DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO = std::mem::zeroed();
        i1.header = header(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(),
            adapter,
            target,
        );
        if DisplayConfigGetDeviceInfo(&mut i1.header) == ERROR_SUCCESS.0 as i32 {
            let bits = i1.Anonymous.value;
            return bits & 0b010 != 0 && bits & 0b100 == 0;
        }
        false
    }
}

// ---- Enumeration -----------------------------------------------------------------------

struct Monitor {
    gdi_name: String,
    hmon: HMONITOR,
    rc_monitor: RECT,
    rc_work: RECT,
}

extern "system" fn monitor_cb(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    unsafe {
        let list = &mut *(lp.0 as *mut Vec<Monitor>);
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            list.push(Monitor {
                gdi_name: from_wide(&mi.szDevice),
                hmon: h,
                rc_monitor: mi.monitorInfo.rcMonitor,
                rc_work: mi.monitorInfo.rcWork,
            });
        }
    }
    true.into()
}

fn monitors() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(monitor_cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

fn active_paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    unsafe {
        for _ in 0..4 {
            let (mut np, mut nm) = (0u32, 0u32);
            // (With no active paths the buffers would be empty, and an empty Vec's pointer is
            // dangling, not null; never hand that to the API.)
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS || np == 0 || nm == 0 {
                return Vec::new();
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            let r = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            );
            if r == ERROR_SUCCESS {
                paths.truncate(np as usize);
                return paths;
            }
            if r != ERROR_INSUFFICIENT_BUFFER {
                break;
            }
        }
        Vec::new()
    }
}

/// Lists active displays, left to right, with their backend and (for HDR) current value.
/// DDC/CI and built-in panels start as `Probing`; the worker fills them in.
pub fn enumerate() -> Vec<Display> {
    let mons = monitors();
    let mut out: Vec<Display> = Vec::new();

    for p in active_paths() {
        if p.flags & DISPLAYCONFIG_PATH_ACTIVE == 0 {
            continue;
        }
        let adapter = p.targetInfo.adapterId;
        let target = p.targetInfo.id;
        unsafe {
            let mut tn: DISPLAYCONFIG_TARGET_DEVICE_NAME = std::mem::zeroed();
            tn.header = header(
                DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(),
                adapter,
                target,
            );
            if DisplayConfigGetDeviceInfo(&mut tn.header) != ERROR_SUCCESS.0 as i32 {
                continue;
            }
            let mut sn: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
            sn.header = header(
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
                p.sourceInfo.adapterId,
                p.sourceInfo.id,
            );
            if DisplayConfigGetDeviceInfo(&mut sn.header) != ERROR_SUCCESS.0 as i32 {
                continue;
            }
            let gdi = from_wide(&sn.viewGdiDeviceName);
            let Some(mon) = mons.iter().find(|m| m.gdi_name.eq_ignore_ascii_case(&gdi)) else {
                continue;
            };

            let tech = tn.outputTechnology;
            let internal = tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                || tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                || tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
                || tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS;
            let hdr = hdr_active(adapter, target);

            let mut name = from_wide(&tn.monitorFriendlyDeviceName);
            if name.trim().is_empty() {
                name = if internal { "Built-in display".into() } else { "Display".into() };
            }

            let (backend, status, value) = if internal {
                // Built-in panels: Windows' own brightness first (checked by the worker);
                // falls back to SDR white level when that is unavailable and HDR is on.
                (Backend::Internal, Status::Probing, 0)
            } else if hdr {
                match sdr_get(adapter, target) {
                    Some(v) => (Backend::Sdr, Status::Ready, v),
                    None => (Backend::Sdr, Status::Unsupported, 0),
                }
            } else {
                (Backend::Ddc, Status::Probing, 0)
            };

            out.push(Display {
                name,
                path: from_wide(&tn.monitorDevicePath),
                adapter,
                target,
                hmon: mon.hmon,
                rc_monitor: mon.rc_monitor,
                rc_work: mon.rc_work,
                internal,
                hdr,
                backend,
                status,
                value,
            });
        }
    }

    out.sort_by_key(|d| (d.rc_monitor.left, d.rc_monitor.top));

    // Disambiguate identical model names: "DELL U2723QE (1)", "DELL U2723QE (2)".
    let names: Vec<String> = out.iter().map(|d| d.name.clone()).collect();
    for (i, d) in out.iter_mut().enumerate() {
        let total = names.iter().filter(|n| **n == names[i]).count();
        if total > 1 {
            let nth = names[..=i].iter().filter(|n| **n == names[i]).count();
            d.name = format!("{} ({nth})", names[i]);
        }
    }
    out
}

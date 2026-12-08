//! DDC/CI brightness (VCP code 0x10) for external monitors in SDR mode.
//!
//! DDC/CI goes over the display cable's I2C channel and is slow (tens of milliseconds
//! per command), so these calls only ever run on the background worker or in `dcctl`.

use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitor, GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
    GetVCPFeatureAndVCPFeatureReply, PHYSICAL_MONITOR, SetVCPFeature,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Gdi::HMONITOR;

const VCP_BRIGHTNESS: u8 = 0x10;

/// An open DDC/CI channel to one physical monitor.
pub struct Ddc {
    handle: HANDLE,
    /// Maximum raw VCP value reported by the monitor (usually 100).
    pub max: u32,
}

impl Ddc {
    /// Opens the first physical monitor behind `hmon` and reads its brightness range.
    /// Returns the channel and the current brightness in percent.
    pub fn open(hmon: HMONITOR) -> Option<(Ddc, u32)> {
        unsafe {
            let mut n = 0u32;
            GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut n).ok()?;
            if n == 0 {
                return None;
            }
            let mut list = vec![PHYSICAL_MONITOR::default(); n as usize];
            GetPhysicalMonitorsFromHMONITOR(hmon, &mut list).ok()?;
            for extra in &list[1..] {
                let _ = DestroyPhysicalMonitor(extra.hPhysicalMonitor);
            }
            let mut ddc = Ddc { handle: list[0].hPhysicalMonitor, max: 0 };
            let (cur, max) = ddc.read_raw()?;
            ddc.max = max;
            Some((ddc, raw_to_percent(cur, max)))
        }
    }

    fn read_raw(&self) -> Option<(u32, u32)> {
        for attempt in 0..3 {
            let (mut cur, mut max) = (0u32, 0u32);
            let ok = unsafe {
                GetVCPFeatureAndVCPFeatureReply(self.handle, VCP_BRIGHTNESS, None, &mut cur, Some(&mut max))
            };
            if ok != 0 && max > 0 {
                return Some((cur.min(max), max));
            }
            if attempt < 2 {
                sleep(Duration::from_millis(40));
            }
        }
        None
    }

    /// Current brightness in percent.
    pub fn get(&self) -> Option<u32> {
        self.read_raw().map(|(cur, max)| raw_to_percent(cur, max))
    }

    /// Sets brightness in percent.
    pub fn set(&self, percent: u32) -> bool {
        let raw = (percent.min(100) * self.max + 50) / 100;
        for attempt in 0..2 {
            if unsafe { SetVCPFeature(self.handle, VCP_BRIGHTNESS, raw) } != 0 {
                return true;
            }
            if attempt == 0 {
                sleep(Duration::from_millis(30));
            }
        }
        false
    }
}

impl Drop for Ddc {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyPhysicalMonitor(self.handle);
        }
    }
}

fn raw_to_percent(cur: u32, max: u32) -> u32 {
    if max == 0 { 0 } else { ((cur * 100 + max / 2) / max).min(100) }
}

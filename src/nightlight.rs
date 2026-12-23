//! Windows Night light on/off.
//!
//! There is no public API. Windows keeps the state in a CloudStore registry value and
//! applies changes to it immediately, so flipping it there does the same as the Quick
//! Settings button. The value is a small serialized record:
//!
//! ```text
//!  0  43 42 01 00 0A 02 01 00 2A 06    header
//! 10  xx xx xx xx xx                   last change, Unix seconds (5-byte varint)
//! 15  2A 2B 0E nn                      nn = payload length
//! 19  43 42 01 00 [10 00] D0 0A ...    payload; `10 00` is present only while on
//! ```
//!
//! Anything that doesn't look exactly like this is left alone.

use std::ffi::c_void;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_BINARY, RegSetKeyValueW};
use windows::core::{PCWSTR, w};

use crate::settings::get_binary;

const KEY: PCWSTR = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current\\default$windows.data.bluelightreduction.bluelightreductionstate\\windows.data.bluelightreduction.bluelightreductionstate"
);
const VALUE: PCWSTR = w!("Data");

const TIME: usize = 10;
const LEN: usize = 18;
const PAYLOAD: usize = 19;
const FLAG: usize = 23;

fn read() -> Option<Vec<u8>> {
    let mut buf = [0u8; 256];
    let n = get_binary(KEY, VALUE, &mut buf)?;
    Some(buf[..n].to_vec())
}

/// Whether the record says "on", or None if it isn't in the expected format.
fn parse(d: &[u8]) -> Option<bool> {
    let magic = [0x43, 0x42, 0x01, 0x00];
    let known = d.len() > FLAG + 2
        && d[..4] == magic
        && d[8..TIME] == [0x2A, 0x06]
        && d[TIME..TIME + 4].iter().all(|b| b & 0x80 != 0)
        && d[TIME + 4] & 0x80 == 0
        && d[15..LEN] == [0x2A, 0x2B, 0x0E]
        && PAYLOAD + (d[LEN] as usize) <= d.len()
        && d[LEN] < 0x7E
        && d[PAYLOAD..FLAG] == magic;
    known.then(|| d[FLAG..FLAG + 2] == [0x10, 0x00])
}

/// The record with the state flipped and its timestamp moved forward (Windows ignores
/// a record that isn't newer than the one it has).
fn flipped(d: &[u8], now: u64) -> Option<Vec<u8>> {
    let on = parse(d)?;
    let mut out = d.to_vec();
    if on {
        out.drain(FLAG..FLAG + 2);
        out[LEN] -= 2;
    } else {
        out.splice(FLAG..FLAG, [0x10, 0x00]);
        out[LEN] += 2;
    }
    let old = (0..5).fold(0u64, |t, i| t | ((d[TIME + i] & 0x7F) as u64) << (7 * i));
    let t = now.max(old + 1);
    for i in 0..5 {
        out[TIME + i] = (t >> (7 * i)) as u8 & 0x7F | if i < 4 { 0x80 } else { 0 };
    }
    Some(out)
}

/// Whether Night light is on. None if Windows has no (recognisable) state for it, which
/// is the case until it has been used once.
pub fn get() -> Option<bool> {
    parse(&read()?)
}

/// Turns Night light on or off and returns the new state, or None if that isn't possible.
pub fn toggle() -> Option<bool> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let new = flipped(&read()?, now)?;
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            KEY,
            VALUE,
            REG_BINARY.0,
            Some(new.as_ptr() as *const c_void),
            new.len() as u32,
        )
    };
    if r == ERROR_SUCCESS { parse(&new) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by Windows 11 (build 26300) with Night light on.
    const ON: [u8; 43] = [
        0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06, 0xE6, 0xA6, 0xAD, 0xD9, 0x06, 0x2A, 0x2B, 0x0E,
        0x15, 0x43, 0x42, 0x01, 0x00, 0x10, 0x00, 0xD0, 0x0A, 0x02, 0xC6, 0x14, 0xBE, 0xCE, 0xB3, 0x96, 0x95, 0xD3,
        0xE4, 0xEE, 0x01, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn flips_both_ways() {
        assert_eq!(parse(&ON), Some(true));
        let off = flipped(&ON, 0).unwrap();
        assert_eq!((parse(&off), off.len(), off[LEN]), (Some(false), 41, 0x13));
        assert_eq!(off[TIME], ON[TIME] + 1); // an older clock still moves time forward
        let on = flipped(&off, 0).unwrap();
        assert_eq!((parse(&on), &on[FLAG..]), (Some(true), &ON[FLAG..]));
    }

    #[test]
    fn rejects_unknown_data() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&ON[..24]), None);
        let mut d = ON;
        d[17] = 0;
        assert_eq!(flipped(&d, 0), None);
    }
}

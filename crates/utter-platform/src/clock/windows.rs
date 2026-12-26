//! `SystemTimeToTzSpecificLocalTime` for the offset and `LOCALE_IFIRSTDAYOFWEEK` for the week.

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK};
use windows::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
};
use windows::core::PCWSTR;

/// 100-nanosecond intervals between 1601-01-01 and 1970-01-01.
const EPOCH_DIFFERENCE: i64 = 116_444_736_000_000_000;

fn file_time(ticks: i64) -> FILETIME {
    FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    }
}

fn ticks(time: FILETIME) -> i64 {
    (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime)
}

pub(super) fn offset_seconds(ms: i64) -> i64 {
    let utc_ticks = ms * 10_000 + EPOCH_DIFFERENCE;
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    let mut back = FILETIME::default();
    // SAFETY: each pointer is to a live local of the type the call writes or reads.
    let converted = unsafe {
        FileTimeToSystemTime(&file_time(utc_ticks), &mut utc)
            .and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut local))
            .and_then(|()| SystemTimeToFileTime(&local, &mut back))
    };
    if converted.is_err() {
        return 0;
    }
    (ticks(back) - utc_ticks).div_euclid(10_000_000)
}

pub(super) fn first_weekday() -> u32 {
    let mut buffer = [0_u16; 4];
    // SAFETY: a null locale name is the user's default; the buffer outlives the call.
    let written =
        unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut buffer)) };
    // "0" is Monday … "6" is Sunday; Foundation counts Sunday as 1.
    match (written, buffer[0]) {
        (2.., digit @ 0x30..=0x36) => u32::from(digit - 0x30 + 1) % 7 + 1,
        _ => 1,
    }
}

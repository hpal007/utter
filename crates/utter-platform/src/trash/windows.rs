//! `SHFileOperationW` deleting with `FOF_ALLOWUNDO`, which sends the file to the Recycle Bin,
//! with no dialog of its own (the window asked first).

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NO_UI, SHFILEOPSTRUCTW, SHFileOperationW,
};
use windows::core::PCWSTR;

pub(super) fn trash(path: &Path) -> Result<(), String> {
    // The list of paths ends in two NULs.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NO_UI).0 as u16,
        ..Default::default()
    };
    // SAFETY: `from` is a NUL-NUL ended wide string that outlives the call.
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code != 0 {
        return Err(format!(
            "Windows could not move it to the Recycle Bin (code {code})."
        ));
    }
    if operation.fAnyOperationsAborted.as_bool() {
        return Err("Moving it to the Recycle Bin was stopped.".into());
    }
    Ok(())
}

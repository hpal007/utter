//! Opens a web address in the person's default browser: a meeting's call link, or a calendar's
//! sign-in page. Windows: `ShellExecuteW` with the `open` verb, never through `cmd`, whose
//! `start` would read the `&` in an address as a second command. macOS: `/usr/bin/open`.

/// Opens `url`, which must be an `https://` or `http://` address, so it is never taken for a file
/// or a program.
pub fn open(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("not a web address".into());
    }
    imp::open(url)
}

#[cfg(target_os = "macos")]
mod imp {
    pub(super) fn open(url: &str) -> Result<(), String> {
        match std::process::Command::new("/usr/bin/open")
            .arg(url)
            .status()
        {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("open ended with {status}")),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[cfg(windows)]
mod imp {
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    /// On a thread of its own, which initializes COM as `ShellExecuteW` asks of its caller.
    pub(super) fn open(url: &str) -> Result<(), String> {
        let url = HSTRING::from(url);
        std::thread::spawn(move || {
            // SAFETY: initializes COM on this new thread; paired below when it succeeded.
            let initialized =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            // SAFETY: every string is a NUL-terminated wide string living through the call; no
            // owner window is given.
            let result =
                unsafe { ShellExecuteW(None, w!("open"), &url, None, None, SW_SHOWNORMAL) };
            if initialized.is_ok() {
                // SAFETY: pairs the successful `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
            // Above 32 is success; the value is not a real handle (ShellExecuteW's docs).
            if result.0 as isize > 32 {
                Ok(())
            } else {
                Err(format!(
                    "Windows could not open it (code {})",
                    result.0 as isize
                ))
            }
        })
        .join()
        .map_err(|_| "the browser could not be opened".to_owned())?
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_web_addresses_open() {
        assert!(super::open("C:\\Windows\\notepad.exe").is_err());
        assert!(super::open("file:///etc/passwd").is_err());
    }
}

//! Launch at login: on the Mac the app's own login item, `SMAppService.mainApp`
//! (macOS 13+); on Windows a value under the person's `Run` key naming this executable, which
//! Settings ▸ Apps ▸ Startup can switch off.

/// Whether the app starts when the person logs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginItem {
    On,
    Off,
    /// Registered, but the OS waits for the person to allow it: in the Mac's System Settings ▸
    /// Login Items, or Windows' Settings ▸ Apps ▸ Startup where it was switched off.
    NeedsApproval,
    /// This build cannot be a login item: on the Mac, before macOS 13 or a status it does not know.
    Unavailable,
}

/// The login item's state now, read from the OS each time.
pub fn login_item() -> LoginItem {
    #[cfg(target_os = "macos")]
    {
        macos::status()
    }
    #[cfg(windows)]
    {
        win::status()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        LoginItem::Unavailable
    }
}

/// Turns launching at login on or off; the state afterwards, or why it could not change.
pub fn set_login_item(on: bool) -> Result<LoginItem, String> {
    #[cfg(target_os = "macos")]
    {
        macos::set(on)?;
    }
    #[cfg(windows)]
    {
        win::set(on)?;
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = on;
        return Err("Launching at login is not available here.".into());
    }
    #[allow(unreachable_code)]
    Ok(login_item())
}

/// Opens the settings where a login item waiting for approval is allowed: the Mac's Login
/// Items, Windows' Startup apps.
pub fn open_login_items() {
    #[cfg(target_os = "macos")]
    macos::open_login_items();
    #[cfg(windows)]
    win::open_startup_apps();
}

#[cfg(target_os = "macos")]
mod macos {
    use super::LoginItem;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSError;

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    /// `SMAppService.Status`'s raw values.
    const NOT_REGISTERED: isize = 0;
    const ENABLED: isize = 1;
    const REQUIRES_APPROVAL: isize = 2;
    /// What the main app reports before it was ever registered (Handy reads it as off too).
    const NOT_FOUND: isize = 3;

    /// `[SMAppService mainAppService]`, or `None` before macOS 13.
    fn main_app() -> Option<Retained<AnyObject>> {
        let class = AnyClass::get(c"SMAppService")?;
        // SAFETY: `mainAppService` is a class property returning the app's service object.
        unsafe { msg_send![class, mainAppService] }
    }

    pub(super) fn status() -> LoginItem {
        let Some(service) = main_app() else {
            return LoginItem::Unavailable;
        };
        // SAFETY: `status` is an `NSInteger` property of `SMAppService`.
        let status: isize = unsafe { msg_send![&*service, status] };
        match status {
            ENABLED => LoginItem::On,
            REQUIRES_APPROVAL => LoginItem::NeedsApproval,
            NOT_REGISTERED | NOT_FOUND => LoginItem::Off,
            _ => LoginItem::Unavailable,
        }
    }

    pub(super) fn set(on: bool) -> Result<(), String> {
        let service = main_app().ok_or("Launching at login needs macOS 13 or later.")?;
        // SAFETY: `registerAndReturnError:` and `unregisterAndReturnError:` return `BOOL` and fill
        // an `NSError` on failure, which `_` turns into the `Err`.
        let result: Result<(), Retained<NSError>> = unsafe {
            if on {
                msg_send![&*service, registerAndReturnError: _]
            } else {
                msg_send![&*service, unregisterAndReturnError: _]
            }
        };
        result.map_err(|error| error.localizedDescription().to_string())
    }

    pub(super) fn open_login_items() {
        let Some(class) = AnyClass::get(c"SMAppService") else {
            return;
        };
        // SAFETY: `openSystemSettingsLoginItems` is a class method with no arguments.
        let _: () = unsafe { msg_send![class, openSystemSettingsLoginItems] };
    }
}

#[cfg(windows)]
mod win {
    use super::LoginItem;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW,
        RegGetValueW, RegSetKeyValueW,
    };
    use windows::core::{HSTRING, w};

    /// The value's data: this executable's path, quoted.
    fn command() -> Option<String> {
        let exe = std::env::current_exe().ok()?;
        Some(format!("\"{}\"", exe.to_str()?))
    }

    /// The value's name: the executable's name without `.exe`, so a dev build and an installed
    /// one keep their own.
    fn value_name() -> Option<HSTRING> {
        let exe = std::env::current_exe().ok()?;
        Some(HSTRING::from(exe.file_stem()?.to_str()?))
    }

    pub(super) fn status() -> LoginItem {
        let (Some(name), Some(command)) = (value_name(), command()) else {
            return LoginItem::Unavailable;
        };
        let mut buffer = vec![0u16; 1024];
        let mut bytes = u32::try_from(buffer.len() * 2).unwrap_or(0);
        // SAFETY: the key name is a NUL-terminated wide string from `w!` and `name` an `HSTRING`;
        // `buffer` is writable for `bytes` bytes, and `bytes` is a valid out-pointer.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                &name,
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if result != ERROR_SUCCESS {
            return LoginItem::Off;
        }
        let units = (bytes as usize / 2).min(buffer.len());
        let stored = String::from_utf16_lossy(&buffer[..units]);
        if !stored.trim_end_matches('\0').eq_ignore_ascii_case(&command) {
            LoginItem::Off
        } else if switched_off(&name) {
            LoginItem::NeedsApproval
        } else {
            LoginItem::On
        }
    }

    /// Whether Settings ▸ Apps ▸ Startup switched this value off: its `StartupApproved\Run`
    /// entry's first byte is odd (2 or 6 on, 3 or 7 off); no entry means on.
    fn switched_off(name: &HSTRING) -> bool {
        let mut buffer = [0u8; 12];
        let mut bytes = u32::try_from(buffer.len()).unwrap_or(0);
        // SAFETY: the key name is a NUL-terminated wide string from `w!` and `name` an `HSTRING`;
        // `buffer` is writable for `bytes` bytes, and `bytes` is a valid out-pointer.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run"),
                name,
                RRF_RT_REG_BINARY,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        result == ERROR_SUCCESS && bytes > 0 && buffer[0] & 1 == 1
    }

    /// Opens Settings ▸ Apps ▸ Startup.
    pub(super) fn open_startup_apps() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let opened = std::process::Command::new("cmd")
            .args(["/C", "start", "", "ms-settings:startupapps"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        if let Err(error) = opened {
            tracing::warn!(%error, "could not open Startup apps");
        }
    }

    pub(super) fn set(on: bool) -> Result<(), String> {
        let name = value_name().ok_or("This program's path could not be read.")?;
        let result = if on {
            let command = command().ok_or("This program's path could not be read.")?;
            let data: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = u32::try_from(data.len() * 2).map_err(|e| e.to_string())?;
            // SAFETY: the key name is a NUL-terminated wide string; `data` is a NUL-terminated
            // UTF-16 string `bytes` long, read only for the call.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                    &name,
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    bytes,
                )
            }
        } else {
            // SAFETY: as above; deleting a value under the person's own Run key.
            let deleted = unsafe {
                RegDeleteKeyValueW(
                    HKEY_CURRENT_USER,
                    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                    &name,
                )
            };
            if deleted == ERROR_FILE_NOT_FOUND {
                ERROR_SUCCESS
            } else {
                deleted
            }
        };
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(windows::core::Error::from(result.to_hresult()).message())
        }
    }
}

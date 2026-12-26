//! Microphone from the privacy consent store, as Handy reads it; nothing else is asked for.

use std::os::windows::process::CommandExt;
use std::process::Command;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::{PCWSTR, w};

use super::{Permission, PermissionKind};

const MICROPHONE: PCWSTR = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone"
);
const MICROPHONE_DESKTOP_APPS: PCWSTR = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone\\NonPackaged"
);
const MICROPHONE_SETTINGS: &str = "ms-settings:privacy-microphone";
/// `CREATE_NO_WINDOW`: no console flashes up for `cmd`.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// One consent switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Allow,
    Deny,
    Unknown,
}

pub(super) fn status(kind: PermissionKind) -> Permission {
    match kind {
        PermissionKind::Microphone => microphone_status(),
        // Hooks, SendInput and UI Automation need no grant at medium integrity.
        PermissionKind::Accessibility => Permission::NotNeeded,
        // No calendar is read on Windows yet.
        PermissionKind::Calendars => Permission::NotNeeded,
    }
}

/// Windows has no prompt for desktop apps: the request opens the settings page.
pub(super) fn request(kind: PermissionKind) {
    if kind == PermissionKind::Microphone {
        open_settings(kind);
    }
}

pub(super) fn open_settings(kind: PermissionKind) {
    if kind != PermissionKind::Microphone {
        return;
    }
    let opened = Command::new("cmd")
        .args(["/C", "start", "", MICROPHONE_SETTINGS])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    if let Err(error) = opened {
        tracing::warn!(%error, "could not open the microphone privacy settings");
    }
}

fn microphone_status() -> Permission {
    combine(
        read_access(HKEY_LOCAL_MACHINE, MICROPHONE),
        read_access(HKEY_CURRENT_USER, MICROPHONE),
        read_access(HKEY_CURRENT_USER, MICROPHONE_DESKTOP_APPS),
    )
}

/// Handy's precedence: the device switch, then the desktop-apps switch, then the apps switch
/// (debloaters set the last to deny without blocking desktop apps). Nothing written = granted.
fn combine(device: Access, apps: Access, desktop_apps: Access) -> Permission {
    if device == Access::Deny || desktop_apps == Access::Deny {
        Permission::Denied
    } else if desktop_apps == Access::Allow {
        Permission::Granted
    } else if apps == Access::Deny {
        Permission::Denied
    } else {
        Permission::Granted
    }
}

fn read_access(root: HKEY, path: PCWSTR) -> Access {
    let mut buffer = [0u16; 32];
    let mut bytes = u32::try_from(size_of_val(&buffer)).unwrap_or(0);
    // SAFETY: `path` and the value name are NUL-terminated wide strings from `w!`; `buffer` is
    // writable for `bytes` bytes and `bytes` is a valid out-pointer for the call.
    let result = unsafe {
        RegGetValueW(
            root,
            path,
            w!("Value"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result != ERROR_SUCCESS {
        return Access::Unknown;
    }
    let units = (bytes as usize / 2).min(buffer.len());
    let value = String::from_utf16_lossy(&buffer[..units]);
    match value.trim_end_matches('\0').to_ascii_lowercase().as_str() {
        "allow" => Access::Allow,
        "deny" => Access::Deny,
        _ => Access::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Access::{Allow, Deny, Unknown};

    #[test]
    fn consent_precedence_matches_handy() {
        assert_eq!(combine(Unknown, Unknown, Unknown), Permission::Granted);
        assert_eq!(combine(Deny, Allow, Allow), Permission::Denied);
        assert_eq!(combine(Allow, Allow, Deny), Permission::Denied);
        assert_eq!(combine(Allow, Deny, Allow), Permission::Granted);
        assert_eq!(combine(Allow, Deny, Unknown), Permission::Denied);
        assert_eq!(combine(Allow, Allow, Unknown), Permission::Granted);
    }
}

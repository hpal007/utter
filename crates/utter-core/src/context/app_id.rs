//! An app's identifier on its OS: the bundle identifier on macOS, the lower-cased executable
//! file name on Windows.

/// `ms-teams.exe` for `C:\Program Files\WindowsApps\…\ms-teams.exe`; `None` for an empty path.
pub fn windows_executable(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?.trim();
    (!name.is_empty()).then(|| name.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_name_lower_cased() {
        assert_eq!(
            windows_executable(r"C:\Program Files\WindowsApps\MSTeams_x64\ms-teams.exe").as_deref(),
            Some("ms-teams.exe")
        );
        assert_eq!(
            windows_executable(r"C:\windows\system32\NOTEPAD.EXE").as_deref(),
            Some("notepad.exe")
        );
        assert_eq!(windows_executable(r"C:\dir\"), None);
        assert_eq!(windows_executable(""), None);
    }
}

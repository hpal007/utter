//! Where the app keeps its config and logs and where its socket listens, computed the same
//! way by the app and by `utter`.

use std::path::{Path, PathBuf};

/// The release app's bundle identifier (`tauri.conf.json`).
pub const IDENTIFIER: &str = "com.harishchandrapal.utterx";

/// Environment variable naming another identifier for `utter` outside a bundle (a dev build,
/// the Dev app on Windows).
pub const IDENTIFIER_VAR: &str = "UTTER_IDENTIFIER";

/// Older name of [`IDENTIFIER_VAR`], still read when the new one is unset.
pub const OLD_IDENTIFIER_VAR: &str = "UTTER_X_IDENTIFIER";

/// The app's config folder, by the rule Tauri's `app_config_dir` uses:
/// `dirs::config_dir()/<identifier>` (`~/Library/Application Support/<id>` on macOS,
/// `%APPDATA%\<id>` on Windows).
pub fn config_dir(identifier: &str) -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(identifier))
}

/// The app's log folder, by the rule Tauri's `app_log_dir` uses: `~/Library/Logs/<identifier>`
/// on macOS, `dirs::data_local_dir()/<identifier>/logs` elsewhere.
pub fn log_dir(identifier: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir().map(|home| home.join("Library/Logs").join(identifier))
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirs::data_local_dir().map(|dir| dir.join(identifier).join("logs"))
    }
}

/// The app identifier `utter` at `exe` talks to: [`IDENTIFIER_VAR`] (or [`OLD_IDENTIFIER_VAR`])
/// if set, else that of the macOS bundle it sits in (`<app>.app/Contents/MacOS/utter`), else
/// the release app's.
pub fn identifier_for(exe: &Path) -> String {
    let named = [IDENTIFIER_VAR, OLD_IDENTIFIER_VAR]
        .into_iter()
        .find_map(|var| {
            let named = std::env::var_os(var)?.into_string().ok()?;
            Some(named.trim().to_owned()).filter(|named| !named.is_empty())
        });
    if let Some(named) = named {
        return named;
    }
    bundle_of(exe)
        .and_then(|bundle| std::fs::read_to_string(bundle.join("Contents/Info.plist")).ok())
        .and_then(|plist| bundle_identifier(&plist))
        .unwrap_or_else(|| IDENTIFIER.to_owned())
}

/// The `.app` folder holding `exe` in its `Contents/MacOS/`.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app";
    is_bundle.then(|| bundle.to_path_buf())
}

/// `CFBundleIdentifier` from an XML `Info.plist`, as Tauri's bundler writes it.
pub fn bundle_identifier(plist: &str) -> Option<String> {
    let after_key = plist.split("<key>CFBundleIdentifier</key>").nth(1)?;
    let value = after_key.trim_start().strip_prefix("<string>")?;
    let end = value.find("</string>")?;
    Some(value[..end].trim().to_owned()).filter(|id| !id.is_empty())
}

/// The address the app's socket listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// A Unix domain socket's file.
    Path(PathBuf),
    /// A named pipe's name, without `\\.\pipe\`.
    Pipe(String),
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Address::Path(path) => write!(f, "{}", path.display()),
            Address::Pipe(name) => write!(f, r"\\.\pipe\{name}"),
        }
    }
}

/// `user` as it goes in a pipe name, one name to one spelling: ASCII letters, digits, `-` and
/// `_` as they are, every other character as `.` and its code point in hex and `.`, so "राम"
/// and "सीता", or "José" and "Josè", get pipes of their own.
#[cfg(any(windows, test))]
fn pipe_user(user: &str) -> String {
    use std::fmt::Write as _;
    let mut name = String::with_capacity(user.len());
    for c in user.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
            name.push(c);
        } else {
            let _ = write!(name, ".{:x}.", u32::from(c));
        }
    }
    name
}

/// The socket of the app with `identifier`: on macOS `<identifier>.sock` in the user's private
/// temp folder; on Windows a pipe named after the identifier and the user, since pipe names
/// are shared by every user on the machine.
pub fn socket_address(identifier: &str) -> std::io::Result<Address> {
    #[cfg(target_os = "macos")]
    {
        let dir = darwin_user_temp_dir().ok_or_else(|| {
            std::io::Error::other("the user's temp folder (_CS_DARWIN_USER_TEMP_DIR) is unknown")
        })?;
        Ok(Address::Path(dir.join(format!("{identifier}.sock"))))
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME")
            .ok()
            .filter(|user| !user.is_empty())
            .ok_or_else(|| std::io::Error::other("the user's name (USERNAME) is not set"))?;
        Ok(Address::Pipe(format!("{identifier}.{}", pipe_user(&user))))
    }
    // Other OSes: only for building and testing `utter` and the protocol; the app does not run.
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let user = std::env::var("USER").unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("{identifier}.{user}"));
        Ok(Address::Path(dir.join("utter.sock")))
    }
}

/// The per-user temp folder macOS keeps private to its owner (`/var/folders/…/T/`).
#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0_u8; 1024];
    // SAFETY: `buf` is valid for writes of `buf.len()` bytes, and confstr writes at most that many,
    // ending with a NUL; it returns 0 on failure.
    let needed = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if needed == 0 || needed > buf.len() {
        return None;
    }
    let text = std::ffi::CStr::from_bytes_until_nul(&buf).ok()?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(text.to_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_user_name_gets_a_pipe_of_its_own() {
        assert_eq!(pipe_user("Maya_S-2"), "Maya_S-2");
        assert_eq!(pipe_user("a.b"), "a.2e.b");
        let names = ["राम", "सीता", "José", "Josè", "Jos", "a.b", "a.2e.b", "ab"];
        let pipes: std::collections::HashSet<String> = names.iter().map(|n| pipe_user(n)).collect();
        assert_eq!(pipes.len(), names.len(), "{pipes:?}");
    }

    #[test]
    fn the_identifier_comes_from_the_bundles_plist() {
        let plist = "<dict>\n\t<key>CFBundleName</key>\n\t<string>Utter Dev</string>\n\t<key>CFBundleIdentifier</key>\n\t<string>com.harishchandrapal.utterx.dev</string>\n</dict>";
        assert_eq!(
            bundle_identifier(plist).as_deref(),
            Some("com.harishchandrapal.utterx.dev")
        );
        assert_eq!(bundle_identifier("<dict></dict>"), None);
    }

    #[test]
    fn utter_inside_a_bundle_finds_it() {
        let exe = Path::new("/Applications/Utter Dev.app/Contents/MacOS/utter");
        assert_eq!(
            bundle_of(exe),
            Some(PathBuf::from("/Applications/Utter Dev.app"))
        );
        assert_eq!(bundle_of(Path::new("/usr/local/bin/utter")), None);
    }

    /// The app finds its config folder through Tauri's `app_config_dir`, `utter` through
    /// [`config_dir`]. They agree only while Tauri's rule is `dirs::config_dir()/<identifier>`
    /// (as in Tauri 2.13.1's `path/desktop.rs`, whose `app_log_dir` [`log_dir`] copies), no
    /// `appDirectoriesOverride` is set, both use the same `dirs` crate, and the identifiers match.
    #[test]
    fn utter_finds_the_config_folder_the_app_uses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        // A Windows checkout may have turned the file's line ends into CRLF.
        let lock = std::fs::read_to_string(root.join("Cargo.lock"))
            .expect("Cargo.lock")
            .replace("\r\n", "\n");
        assert_eq!(
            lock.matches("\nname = \"dirs\"\n").count(),
            1,
            "Tauri and utter-common lock one `dirs`"
        );
        assert!(
            lock.contains("\nname = \"tauri\"\nversion = \"2.13.1\"\n"),
            "a new Tauri: read its `app_config_dir` again, then update this test"
        );
        let mut configs = 0;
        for entry in std::fs::read_dir(root.join("src-tauri")).expect("src-tauri") {
            let path = entry.expect("entry").path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if !(name.starts_with("tauri.") && name.ends_with(".conf.json")) {
                continue;
            }
            configs += 1;
            let text = std::fs::read_to_string(&path).expect("config");
            let config: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            assert!(
                config["app"]["appDirectoriesOverride"].is_null(),
                "{name} moves the app's folders away from where `utter` looks"
            );
            if name == "tauri.conf.json" {
                assert_eq!(config["identifier"], IDENTIFIER);
            }
        }
        assert!(configs >= 1);
    }

    #[test]
    fn the_log_folder_is_the_identifiers() {
        if let Some(dir) = log_dir(IDENTIFIER) {
            assert!(dir.components().any(|c| c.as_os_str() == IDENTIFIER));
            if cfg!(target_os = "macos") {
                assert!(dir.ends_with(Path::new("Library/Logs").join(IDENTIFIER)));
            }
        }
    }

    #[test]
    fn the_config_folder_ends_with_the_identifier() {
        if let Some(dir) = config_dir(IDENTIFIER) {
            assert!(dir.ends_with(IDENTIFIER));
        }
    }
}

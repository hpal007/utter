//! Maps the app a dictation lands in (a macOS bundle identifier or a Windows executable name) to
//! its kind, which selects the cleanup prompt's addenda.

use super::style_prompt::AppCategory;
use crate::unicode_text::{
    canonically_equal, has_prefix, lowercased, trim_whitespaces_and_newlines,
};

/// Well-known apps by lowercased bundle identifier.
pub const BUILT_IN_CATEGORIES: &[(&str, AppCategory)] = &[
    ("net.whatsapp.whatsapp", AppCategory::Personal),
    ("com.apple.mobilesms", AppCategory::Personal),
    ("ru.keepcoder.telegram", AppCategory::Personal),
    ("com.hnc.discord", AppCategory::Personal),
    ("org.whispersystems.signal-desktop", AppCategory::Personal),
    ("com.tinyspeck.slackmacgap", AppCategory::Work),
    ("com.microsoft.teams2", AppCategory::Work),
    ("com.microsoft.teams", AppCategory::Work),
    ("us.zoom.xos", AppCategory::Work),
    ("com.apple.mail", AppCategory::Email),
    ("com.microsoft.outlook", AppCategory::Email),
    ("com.readdle.smartemail-mac", AppCategory::Email),
];

/// Terminals and editors, where words are commands. An entry
/// ending in a dot is a vendor's whole family (`com.jetbrains.`).
pub const CODING_BUNDLE_IDS: &[&str] = &[
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "dev.warp.warp-stable",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.microsoft.vscode",
    "com.todesktop.230313mzl4w4u92",
    "com.apple.dt.xcode",
    "dev.zed.zed",
    "com.jetbrains.",
];

/// Well-known Windows apps by lower-cased executable name.
pub const WINDOWS_CATEGORIES: &[(&str, AppCategory)] = &[
    ("whatsapp.exe", AppCategory::Personal),
    ("whatsapp.root.exe", AppCategory::Personal),
    ("telegram.exe", AppCategory::Personal),
    ("discord.exe", AppCategory::Personal),
    ("signal.exe", AppCategory::Personal),
    ("slack.exe", AppCategory::Work),
    ("ms-teams.exe", AppCategory::Work),
    ("teams.exe", AppCategory::Work),
    ("zoom.exe", AppCategory::Work),
    ("olk.exe", AppCategory::Email),
    ("outlook.exe", AppCategory::Email),
];

/// Windows terminals and editors by lower-cased executable name.
pub const WINDOWS_CODING_EXECUTABLES: &[&str] = &[
    "windowsterminal.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "code.exe",
    "cursor.exe",
    "zed.exe",
];

/// The kind of app `bundle_id` is (a macOS bundle identifier or a Windows executable name);
/// anything not listed is Other.
pub fn category(bundle_id: Option<&str>) -> AppCategory {
    let Some(bundle_id) = bundle_id else {
        return AppCategory::Other;
    };
    let clean = lowercased(trim_whitespaces_and_newlines(bundle_id));
    if clean.is_empty() {
        return AppCategory::Other;
    }
    let coding = CODING_BUNDLE_IDS.iter().any(|id| {
        if id.ends_with('.') {
            has_prefix(&clean, id)
        } else {
            canonically_equal(id, &clean)
        }
    });
    if coding
        || WINDOWS_CODING_EXECUTABLES
            .iter()
            .any(|id| canonically_equal(id, &clean))
    {
        return AppCategory::Coding;
    }
    BUILT_IN_CATEGORIES
        .iter()
        .chain(WINDOWS_CATEGORIES)
        .find(|(id, _)| canonically_equal(id, &clean))
        .map_or(AppCategory::Other, |(_, category)| *category)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trimmed_and_case_folded() {
        assert_eq!(category(Some("  US.Zoom.xos\n")), AppCategory::Work);
        assert_eq!(category(Some("   ")), AppCategory::Other);
        assert_eq!(category(Some("com.jetbrains")), AppCategory::Other);
    }
}

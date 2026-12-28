//! The newest release on GitHub, for the notice that a new version is out. Only its version and
//! its files' names are read: the page to open is made here, so the answer cannot name another.

use std::time::Duration;

use serde::Deserialize;

/// GitHub's newest full release; drafts and pre-releases are never answered here.
const LATEST: &str = "https://api.github.com/repos/hpal007/utter/releases/latest";
/// A release's page, its tag after it.
const PAGE: &str = "https://github.com/hpal007/utter/releases/tag/";
const TIMEOUT: Duration = Duration::from_secs(15);
/// How this OS's download ends (reference/guides/packaging.md, "Publishing a version").
const DOWNLOAD: &str = if cfg!(windows) {
    "_x64-setup.exe"
} else {
    "_aarch64.dmg"
};

/// A version as Utter numbers them, `0.2.722`; later ones are greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// Reads `0.2.722`; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            part.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| part.parse().ok())
                .flatten()
        });
        let version = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self(version))
    }

    /// The page its release is downloaded from.
    pub fn page(self) -> String {
        format!("{PAGE}v{self}")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self([major, minor, patch]) = self;
        write!(f, "{major}.{minor}.{patch}")
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

/// Asks GitHub for the newest release; `None` when it has no download for this OS. Blocking.
/// Sends nothing but the request, under the plain name "utter", which GitHub requires.
pub fn latest() -> Result<Option<Version>, String> {
    let response = reqwest::blocking::Client::builder()
        .timeout(TIMEOUT)
        .user_agent("utter")
        .build()
        .and_then(|client| client.get(LATEST).send())
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("GitHub answered {}", response.status()));
    }
    let text = response.text().map_err(|error| error.to_string())?;
    read(&text, DOWNLOAD)
}

/// The version `text` names, when one of its files ends in `download`.
fn read(text: &str, download: &str) -> Result<Option<Version>, String> {
    let release: Release = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let version = release
        .tag_name
        .strip_prefix('v')
        .and_then(Version::parse)
        .ok_or("the newest release's tag is not a version")?;
    let here = release.assets.iter().any(|a| a.name.ends_with(download));
    Ok(here.then_some(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    #[test]
    fn versions_compare_by_number_not_by_letter() {
        assert!(version("0.2.10") > version("0.2.9"));
        assert!(version("0.3.0") > version("0.2.722"));
        assert_eq!(version("0.2.1"), version("0.2.1"));
        for wrong in ["", "0.2", "0.2.1.4", "0.2.x", "0.2.+1", "0.2.", "v0.2.1"] {
            assert_eq!(Version::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_release_counts_only_with_a_download_for_this_os() {
        let text = r#"{"tag_name":"v0.2.9","html_url":"https://example.com",
            "assets":[{"name":"Utter_0.2.9_aarch64.dmg"}]}"#;
        assert_eq!(read(text, "_aarch64.dmg"), Ok(Some(version("0.2.9"))));
        assert_eq!(read(text, "_x64-setup.exe"), Ok(None));
    }

    #[test]
    fn the_page_is_always_utters_own() {
        assert_eq!(
            version("0.2.9").page(),
            "https://github.com/hpal007/utter/releases/tag/v0.2.9"
        );
        assert!(read(r#"{"tag_name":"v1/../../x","assets":[]}"#, ".dmg").is_err());
        assert!(read("not json", ".dmg").is_err());
    }
}

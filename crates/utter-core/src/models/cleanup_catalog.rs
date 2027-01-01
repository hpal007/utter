//! The cleanup model catalog, read from `models.json` in Utter's Hugging Face repo, so no
//! model is named in the code. Each entry gives its name, its file at a pinned commit with size
//! and SHA-256, how the helper runs it, the prompt it was trained on, and the ids it replaces;
//! one is marked recommended. Models the person adds in Settings ([`AddedModel`], kept in
//! settings.toml) join the list: those are never downloaded or recommended.

use serde::{Deserialize, Serialize};

use super::cleanup_model::CleanupProfile;

/// The `models.json` format this app reads.
pub const FORMAT: u32 = 1;

/// The `cleanup_model` value meaning "the catalog's recommended model", whichever that is.
pub const RECOMMENDED: &str = "utter-dictation-cleanup";

/// The parsed `models.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub format: u32,
    pub models: Vec<Entry>,
}

/// One cleanup model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The id `cleanup_model` and History use.
    pub id: String,
    /// The display name.
    pub name: String,
    #[serde(default)]
    pub detail: String,
    /// Its file name in the repo and in the models folder.
    pub file: String,
    /// The repo's commit the file is fetched at; none for a local entry.
    #[serde(default)]
    pub revision: String,
    pub sha256: String,
    pub size_bytes: u64,
    /// How the helper runs it.
    pub runtime: Runtime,
    /// The prompt it was trained on.
    pub prompt: Prompt,
    /// The drafter model it speculates with, at its own address.
    #[serde(default)]
    pub drafter: Option<Drafter>,
    /// The one to suggest first.
    #[serde(default)]
    pub recommended: bool,
    /// Older ids it replaces, so a `cleanup_model` or History row naming one still finds it.
    #[serde(default)]
    pub replaces: Vec<String>,
    /// Added by the person ([`AddedModel`]), not in `models.json`: its file is only ever a copy
    /// on this computer.
    #[serde(skip)]
    pub local: bool,
}

/// A drafter file, at its full address; an added model's drafter picked from a file has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drafter {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    pub file: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// A cleanup model the person added in Settings, as settings.toml keeps it under
/// `[[cleanup_models]]`: an [`Entry`] with no commit, never recommended, replacing nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedModel {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Its file name in the models folder.
    pub file: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub runtime: Runtime,
    pub prompt: Prompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafter: Option<Drafter>,
}

impl AddedModel {
    /// The catalog entry it stands for.
    pub fn entry(&self) -> Entry {
        Entry {
            id: self.id.clone(),
            name: self.name.clone(),
            detail: self.detail.clone(),
            file: self.file.clone(),
            revision: String::new(),
            sha256: self.sha256.clone(),
            size_bytes: self.size_bytes,
            runtime: self.runtime,
            prompt: self.prompt,
            drafter: self.drafter.clone(),
            recommended: false,
            replaces: Vec::new(),
            local: true,
        }
    }

    /// Why it cannot be used, checked as `models.json`'s entries are (a drafter needs no
    /// address); `None` when it can.
    pub fn problem(&self) -> Option<String> {
        let id = self.id.as_str();
        if id.is_empty() || id == RECOMMENDED {
            return Some(format!("the id \"{id}\" is empty or reserved"));
        }
        if self.name.trim().is_empty() {
            return Some(format!("{id} needs a name"));
        }
        if !plain_gguf(&self.file) || !hex_sha256(&self.sha256) || self.size_bytes == 0 {
            return Some(format!(
                "{id} needs a .gguf file name, its SHA-256 and size"
            ));
        }
        match (&self.drafter, self.runtime) {
            (None, Runtime::Gemma) => Some(format!("{id} runs on Gemma and needs its drafter")),
            (Some(d), _)
                if (!d.url.is_empty() && !d.url.starts_with("https://"))
                    || !plain_gguf(&d.file)
                    || !hex_sha256(&d.sha256)
                    || d.size_bytes == 0 =>
            {
                Some(format!("{id}'s drafter is not complete"))
            }
            _ => None,
        }
    }
}

/// Whether `s` is a 64-digit hex SHA-256.
fn hex_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `s` is a plain `.gguf` file name, with no folder in it.
fn plain_gguf(s: &str) -> bool {
    !s.is_empty() && !s.contains(['/', '\\']) && s != "." && s != ".." && s.ends_with(".gguf")
}

/// How the helper runs a model: Qwen speculates from the transcript it is given; Gemma
/// speculates with its drafter and caches its whole sliding window; LFM3 caches its whole
/// sliding window, with no speculation and its GGUF's repeat penalty off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Qwen,
    Gemma,
    Lfm3,
}

impl Runtime {
    /// Every runtime, in the order Settings offers them.
    pub const ALL: [Runtime; 3] = [Runtime::Qwen, Runtime::Gemma, Runtime::Lfm3];

    /// Its name in settings.toml and `models.json`.
    pub fn name(self) -> &'static str {
        match self {
            Runtime::Qwen => "qwen",
            Runtime::Gemma => "gemma",
            Runtime::Lfm3 => "lfm3",
        }
    }

    /// How Settings names it.
    pub fn label(self) -> &'static str {
        match self {
            Runtime::Qwen => "Qwen",
            Runtime::Gemma => "Gemma",
            Runtime::Lfm3 => "LFM3",
        }
    }

    /// What it does differently, in one line.
    pub fn about(self) -> &'static str {
        match self {
            Runtime::Qwen => "Drafts ahead from the prompt.",
            Runtime::Gemma => "Caches its whole window. Needs a drafter.",
            Runtime::Lfm3 => "Caches its whole window; no repeat penalty.",
        }
    }

    /// The runtime `name` names.
    pub fn named(name: &str) -> Option<Runtime> {
        Self::ALL.into_iter().find(|r| r.name() == name)
    }
}

/// The prompt contract a model was trained on, by its name in `models.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Prompt {
    /// [`CleanupProfile::Utter`]: its training prompt and the bare transcript.
    Utter,
    /// [`CleanupProfile::UtterV4`]: the one-line prompt and the bare transcript.
    UtterV4,
    /// [`CleanupProfile::UtterV4Rules`]: the v4-rules rulebook and the bare transcript.
    UtterV4Rules,
    /// [`CleanupProfile::UtterV6Rules`]: the v6 rulebook and the bare transcript.
    UtterV6Rules,
}

impl Prompt {
    /// Every prompt, in the order Settings offers them.
    pub const ALL: [Prompt; 4] = [
        Prompt::Utter,
        Prompt::UtterV4,
        Prompt::UtterV4Rules,
        Prompt::UtterV6Rules,
    ];

    /// Its name in settings.toml and `models.json`.
    pub fn name(self) -> &'static str {
        match self {
            Prompt::Utter => "utter",
            Prompt::UtterV4 => "utter-v4",
            Prompt::UtterV4Rules => "utter-v4-rules",
            Prompt::UtterV6Rules => "utter-v6-rules",
        }
    }

    /// How Settings names it.
    pub fn label(self) -> &'static str {
        match self {
            Prompt::Utter => "Utter",
            Prompt::UtterV4 => "Utter v4",
            Prompt::UtterV4Rules => "Utter v4 rules",
            Prompt::UtterV6Rules => "Utter v6 rules",
        }
    }

    /// What the model is sent, in one line.
    pub fn about(self) -> &'static str {
        match self {
            Prompt::Utter => "The training prompt and the bare transcript.",
            Prompt::UtterV4 => "The one-line prompt and the bare transcript.",
            Prompt::UtterV4Rules => "The v4-rules rulebook and the bare transcript.",
            Prompt::UtterV6Rules => "The v6 rulebook and the bare transcript.",
        }
    }

    /// The prompt `name` names.
    pub fn named(name: &str) -> Option<Prompt> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    pub fn profile(self) -> CleanupProfile {
        match self {
            Prompt::Utter => CleanupProfile::Utter,
            Prompt::UtterV4 => CleanupProfile::UtterV4,
            Prompt::UtterV4Rules => CleanupProfile::UtterV4Rules,
            Prompt::UtterV6Rules => CleanupProfile::UtterV6Rules,
        }
    }
}

impl Catalog {
    /// The entry `chosen` names: the recommended one for [`RECOMMENDED`], else the one with that
    /// id or replacing it.
    pub fn find(&self, chosen: &str) -> Option<&Entry> {
        if chosen == RECOMMENDED {
            return self.recommended();
        }
        self.models.iter().find(|e| e.id == chosen).or_else(|| {
            self.models
                .iter()
                .find(|e| e.replaces.iter().any(|r| r == chosen))
        })
    }

    /// The recommended entry; the first published when none is marked. A local entry never is.
    pub fn recommended(&self) -> Option<&Entry> {
        let published = || self.models.iter().filter(|e| !e.local);
        published()
            .find(|e| e.recommended)
            .or_else(|| published().next())
    }

    /// This catalog with the person's `added` models appended, skipping any that does not check
    /// out ([`AddedModel::problem`]) or whose id this catalog already names: a published model wins over an added one.
    pub fn with_added(mut self, added: &[AddedModel]) -> Catalog {
        for model in added {
            if model.problem().is_some() || self.find(&model.id).is_some() {
                continue;
            }
            self.models.push(model.entry());
        }
        self
    }

    /// The new `cleanup_model` value when `chosen` is an id an entry replaces: [`RECOMMENDED`]
    /// for the recommended entry, else its own id; `None` when no change is needed.
    pub fn renamed(&self, chosen: &str) -> Option<String> {
        if chosen == RECOMMENDED || self.models.iter().any(|e| e.id == chosen) {
            return None;
        }
        let entry = self.find(chosen)?;
        let recommended = self.recommended().is_some_and(|r| r.id == entry.id);
        Some(if recommended {
            RECOMMENDED.to_owned()
        } else {
            entry.id.clone()
        })
    }
}

impl Entry {
    /// The file's address in `repo` (`owner/name`) at its commit.
    pub fn url(&self, repo: &str) -> String {
        format!(
            "https://huggingface.co/{repo}/resolve/{}/{}",
            self.revision, self.file
        )
    }

    /// The model and its drafter together.
    pub fn size_with_drafter(&self) -> u64 {
        self.size_bytes + self.drafter.as_ref().map_or(0, |d| d.size_bytes)
    }
}

/// Parses and checks `models.json`: its format, unique ids none equal to [`RECOMMENDED`], plain
/// file names, 64-digit hex SHA-256s, and an https drafter for every Gemma model.
pub fn parse(text: &str) -> Result<Catalog, String> {
    let catalog: Catalog =
        serde_json::from_str(text).map_err(|e| format!("models.json does not read: {e}"))?;
    if catalog.format != FORMAT {
        return Err(format!(
            "models.json is format {}; this Utter reads {FORMAT}",
            catalog.format
        ));
    }
    let (hex, plain) = (hex_sha256, plain_gguf);
    let mut seen: Vec<&str> = Vec::new();
    for entry in &catalog.models {
        let id = entry.id.as_str();
        if id.is_empty() || id == RECOMMENDED || seen.contains(&id) {
            return Err(format!(
                "models.json: the id \"{id}\" is empty, reserved or repeated"
            ));
        }
        seen.push(id);
        if !plain(&entry.file) || !hex(&entry.sha256) || entry.size_bytes == 0 {
            return Err(format!(
                "models.json: {id} needs a .gguf file name, its SHA-256 and size"
            ));
        }
        if entry.revision.is_empty() || entry.revision.contains(['/', '\\']) {
            return Err(format!("models.json: {id} needs the commit its file is at"));
        }
        match (&entry.drafter, entry.runtime) {
            (None, Runtime::Gemma) => {
                return Err(format!(
                    "models.json: {id} runs on Gemma and needs its drafter"
                ));
            }
            (Some(d), _)
                if !d.url.starts_with("https://")
                    || !plain(&d.file)
                    || !hex(&d.sha256)
                    || d.size_bytes == 0 =>
            {
                return Err(format!("models.json: {id}'s drafter is not complete"));
            }
            _ => {}
        }
    }
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"{
      "format": 1,
      "models": [
        {"id": "qwen", "name": "Qwen", "file": "q.gguf", "revision": "abc", "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
         "size_bytes": 10, "runtime": "qwen", "prompt": "utter", "recommended": true, "replaces": ["old-qwen"]},
        {"id": "gemma", "name": "Gemma", "file": "g.gguf", "revision": "abc", "sha256": "2222222222222222222222222222222222222222222222222222222222222222",
         "size_bytes": 20, "runtime": "gemma", "prompt": "utter", "replaces": ["old-gemma"],
         "drafter": {"url": "https://example.com/d.gguf", "file": "d.gguf", "sha256": "3333333333333333333333333333333333333333333333333333333333333333", "size_bytes": 5}}
      ]
    }"#;

    #[test]
    fn the_catalog_names_the_models_and_what_they_stand_in_for() {
        let catalog = parse(TEXT).expect("reads");
        assert_eq!(
            catalog.find(RECOMMENDED).map(|e| e.id.as_str()),
            Some("qwen")
        );
        assert_eq!(catalog.find("gemma").map(|e| e.id.as_str()), Some("gemma"));
        assert_eq!(
            catalog.find("old-gemma").map(|e| e.id.as_str()),
            Some("gemma")
        );
        assert!(catalog.find("other").is_none());
        assert_eq!(catalog.renamed("old-qwen").as_deref(), Some(RECOMMENDED));
        assert_eq!(catalog.renamed("old-gemma").as_deref(), Some("gemma"));
        assert_eq!(catalog.renamed("gemma"), None);
        assert_eq!(catalog.renamed("/m/mine.gguf"), None);
        let gemma = catalog.find("gemma").expect("gemma");
        assert_eq!(gemma.size_with_drafter(), 25);
        assert_eq!(
            gemma.url("me/repo"),
            "https://huggingface.co/me/repo/resolve/abc/g.gguf"
        );
        assert_eq!(gemma.prompt.profile(), CleanupProfile::Utter);
    }

    #[test]
    fn a_catalog_that_does_not_check_out_is_refused() {
        assert!(parse(&TEXT.replace("\"format\": 1", "\"format\": 2")).is_err());
        assert!(parse(&TEXT.replace("\"q.gguf\"", "\"../q.gguf\"")).is_err());
        assert!(parse(&TEXT.replace("\"gemma\", \"name\"", "\"qwen\", \"name\"")).is_err());
        assert!(parse(&TEXT.replace("https://example.com", "http://example.com")).is_err());
        assert!(
            parse(&TEXT.replace(r#""id": "qwen""#, r#""id": "utter-dictation-cleanup""#)).is_err()
        );
        let no_commit = TEXT.replacen(r#""revision": "abc""#, r#""revision": """#, 1);
        assert!(parse(&no_commit).is_err());
        assert!(parse("not json").is_err());
    }

    /// An added model with `runtime` and `prompt`, and no drafter.
    fn added(id: &str, runtime: Runtime, prompt: Prompt) -> AddedModel {
        AddedModel {
            id: id.into(),
            name: id.into(),
            detail: String::new(),
            file: format!("{id}.gguf"),
            sha256: "7".repeat(64),
            size_bytes: 30,
            runtime,
            prompt,
            drafter: None,
        }
    }

    #[test]
    fn an_added_model_is_found_by_its_id_with_its_own_prompt_and_never_recommended() {
        let mine = added("mine", Runtime::Qwen, Prompt::UtterV4);
        let taken = added("qwen", Runtime::Qwen, Prompt::Utter);
        let catalog = parse(TEXT).expect("reads").with_added(&[mine, taken]);
        assert_eq!(
            catalog
                .models
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["qwen", "gemma", "mine"]
        );
        let mine = catalog.find("mine").expect("mine");
        assert!(mine.local && !mine.recommended);
        assert_eq!(mine.prompt.profile(), CleanupProfile::UtterV4);
        assert_eq!(catalog.find("qwen").map(|e| e.local), Some(false));
        assert_eq!(
            catalog.find(RECOMMENDED).map(|e| e.id.as_str()),
            Some("qwen")
        );
        // Before the first fetch, the added model is listed and still not the recommended one.
        let only_added =
            Catalog::default().with_added(&[added("mine", Runtime::Qwen, Prompt::UtterV4)]);
        assert!(only_added.find("mine").is_some());
        assert!(only_added.recommended().is_none());
    }

    #[test]
    fn an_added_model_that_does_not_check_out_is_left_out() {
        let gemma = added("g", Runtime::Gemma, Prompt::Utter);
        assert!(gemma.problem().is_some(), "Gemma needs its drafter");
        let mut with_drafter = gemma.clone();
        with_drafter.drafter = Some(Drafter {
            url: String::new(),
            file: "d.gguf".into(),
            sha256: "8".repeat(64),
            size_bytes: 5,
        });
        assert_eq!(
            with_drafter.problem(),
            None,
            "a picked drafter needs no address"
        );
        let mut nameless = added("n", Runtime::Lfm3, Prompt::UtterV4Rules);
        nameless.name = " ".into();
        let mut in_a_folder = added("f", Runtime::Qwen, Prompt::Utter);
        in_a_folder.file = "../f.gguf".into();
        let catalog = Catalog::default().with_added(&[gemma, nameless, in_a_folder, with_drafter]);
        assert_eq!(
            catalog
                .models
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["g"]
        );
    }

    #[test]
    fn the_names_are_those_the_files_use() {
        for runtime in Runtime::ALL {
            let named: Runtime =
                serde_json::from_str(&format!("\"{}\"", runtime.name())).expect("reads");
            assert_eq!(named, runtime);
            assert_eq!(Runtime::named(runtime.name()), Some(runtime));
        }
        for prompt in Prompt::ALL {
            let named: Prompt =
                serde_json::from_str(&format!("\"{}\"", prompt.name())).expect("reads");
            assert_eq!(named, prompt);
            assert_eq!(Prompt::named(prompt.name()), Some(prompt));
        }
    }

    #[test]
    fn with_none_marked_the_first_is_recommended() {
        let catalog = parse(&TEXT.replace("\"recommended\": true, ", "")).expect("reads");
        assert_eq!(catalog.recommended().map(|e| e.id.as_str()), Some("qwen"));
        assert!(Catalog::default().recommended().is_none());
    }
}

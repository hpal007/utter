//! The app's settings: the `settings.toml` model shared with `utter` (utter-common), held in
//! memory, with this OS's default keys and the one listener told of each change.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use utter_common::settings::file::{Reading, SettingsFile};
pub use utter_common::settings::*;
use utter_core::shortcuts::Role;
use utter_core::shortcuts::binding::{Binding, Kind, exact_codes_preserving_sides};
use utter_core::shortcuts::key_names;
use utter_platform::audio::Microphone;
use utter_platform::hotkey;

/// The OS's default keys, which only utter-platform knows, and the microphone it opens.
pub trait SettingsExt {
    /// The binding `role` has now, defaults applied.
    fn binding(&self, role: Role) -> Binding;
    /// The key listened for as `role`, as `settings.toml` names it ("off" for none), the default
    /// when none is stored; `None` for a key with no name.
    fn key_in_effect(&self, role: Role) -> Option<String>;
    /// The microphone a dictation or a meeting opens.
    fn microphone(&self) -> Microphone<'_>;
}

impl SettingsExt for Settings {
    fn binding(&self, role: Role) -> Binding {
        self.stored_binding(role).unwrap_or_else(|| match role {
            Role::Hold => hotkey::default_hold(),
            Role::Toggle => hotkey::default_toggle(),
            Role::Note => hotkey::default_note(),
        })
    }

    fn key_in_effect(&self, role: Role) -> Option<String> {
        key_name(&self.binding(role))
    }

    fn microphone(&self) -> Microphone<'_> {
        match self.microphone.as_deref() {
            None => Microphone::BuiltIn,
            Some(SYSTEM_MICROPHONE) => Microphone::SystemDefault,
            Some(id) => Microphone::Device(id),
        }
    }
}

/// The keys offered to hold, as `settings.toml` names them: this OS's presets.
pub fn hold_presets() -> Vec<String> {
    hotkey::presets().iter().filter_map(key_name).collect()
}

/// A key as settings.toml names it. A key that says nothing of its modifiers' sides (the presets
/// and the default keys) has no name that gives it back exactly, so it is named as Settings
/// saves it: a modifier key by its own side ("Right Option"), the modifiers held with a key by
/// either ("Cmd + Right Option", "Option + S").
fn key_name(binding: &Binding) -> Option<String> {
    key_names::name(binding, hotkey::OS).or_else(|| {
        if binding.exact_modifier_key_codes.is_some() {
            return None;
        }
        let mut sides = exact_codes_preserving_sides(binding.modifiers);
        if binding.kind == Kind::ModifierKey {
            sides.insert(binding.key_code);
        }
        let named = Binding {
            exact_modifier_key_codes: Some(sides),
            ..binding.clone()
        };
        key_names::name(&named, hotkey::OS)
    })
}

/// Called with the settings after each change.
type Listener = Box<dyn Fn(&Settings) + Send + Sync>;

#[derive(Debug)]
struct Inner {
    file: SettingsFile,
    current: Settings,
    /// What in the file was not used, from the last reading and apply (`utter status`).
    problems: Vec<String>,
}

/// The settings, the file they live in, and who is told when they change.
pub struct SettingsStore {
    inner: Mutex<Inner>,
    listener: OnceLock<Listener>,
}

impl std::fmt::Debug for SettingsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsStore").finish_non_exhaustive()
    }
}

impl SettingsStore {
    /// Reads `settings.toml` in `dir`. A value that does not parse gives that field's default,
    /// and such a file is first copied aside.
    pub fn load(dir: &Path) -> Self {
        let (file, reading) = SettingsFile::open(dir);
        let Reading {
            settings: current,
            problems,
            ..
        } = reading;
        for problem in &problems {
            tracing::warn!(%problem, "a setting did not read; its default is used");
        }
        Self {
            inner: Mutex::new(Inner {
                file,
                current,
                problems: problems
                    .iter()
                    .map(|p| p.with_outcome("defaults are used"))
                    .collect(),
            }),
            listener: OnceLock::new(),
        }
    }

    /// Sets the one listener told of every change; a second call is ignored.
    pub fn on_change(&self, listener: impl Fn(&Settings) + Send + Sync + 'static) {
        if self.listener.set(Box::new(listener)).is_err() {
            tracing::warn!("settings listener already set");
        }
    }

    pub fn get(&self) -> Settings {
        self.lock().current.clone()
    }

    pub fn path(&self) -> PathBuf {
        self.lock().file.path().to_path_buf()
    }

    /// What in the file was not used, as last read and applied.
    pub fn problems(&self) -> Vec<String> {
        self.lock().problems.clone()
    }

    pub fn set_problems(&self, problems: Vec<String>) {
        self.lock().problems = problems;
    }

    /// Applies `change` and writes the file, changing only the values that differ; an edit by
    /// hand not yet read is kept.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> std::io::Result<Settings> {
        self.change(|inner| {
            let mut next = inner.current.clone();
            change(&mut next);
            inner.file.write_change(&inner.current, &next)?;
            Ok(next)
        })
    }

    /// Writes `text` as the whole file and uses `next`, what it holds once checked (`utter config
    /// edit`).
    pub fn replace_text(&self, text: &str, next: Settings) -> std::io::Result<Settings> {
        self.change(|inner| {
            inner.file.write_text(text)?;
            Ok(next)
        })
    }

    /// Uses `next` without writing it: the file already says it (an edit by hand).
    pub fn adopt(&self, next: Settings) -> Settings {
        let adopted = self.change(|_| Ok(next));
        adopted.unwrap_or_else(|_: std::io::Error| self.get())
    }

    /// The file read again if it was edited by hand since it was last read or written.
    pub fn reread_if_changed(&self) -> Option<Reading> {
        self.lock().file.reread_if_changed()
    }

    fn change(
        &self,
        make: impl FnOnce(&mut Inner) -> std::io::Result<Settings>,
    ) -> std::io::Result<Settings> {
        let mut inner = self.lock();
        let next = make(&mut inner)?;
        inner.current = next.clone();
        // Told under the lock, so listeners see changes in the order they were made; a
        // listener must not read the store.
        if let Some(listener) = self.listener.get() {
            listener(&next);
        }
        Ok(next)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock leaves plain data behind; keep using it.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use utter_common::settings::file::FILE_NAME;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("utter-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn the_default_hold_key_has_a_name_and_is_the_first_offered() {
        let default = Settings::default().key_in_effect(Role::Hold);
        assert!(default.is_some());
        assert_eq!(hold_presets().first(), default.as_ref());
        assert_eq!(hold_presets().len(), hotkey::presets().len());
    }

    #[test]
    fn a_modifier_held_on_either_side_is_named_by_its_own() {
        let settings = Settings {
            hold_shortcut: Some(Shortcut::from(&Binding::modifier_key(54))),
            ..Settings::default()
        };
        let name = if cfg!(windows) {
            "Right Win"
        } else {
            "Right Cmd"
        };
        assert_eq!(settings.key_in_effect(Role::Hold).as_deref(), Some(name));
    }

    #[test]
    fn missing_fields_read_as_defaults_and_updates_persist() {
        let dir = folder("settings");
        std::fs::write(dir.join(FILE_NAME), "model = \"nemotron-3.5-1120ms\"\n").expect("write");
        let store = SettingsStore::load(&dir);
        assert_eq!(store.get().model.as_deref(), Some("nemotron-3.5-1120ms"));
        assert_eq!(store.get().language, "auto");
        store
            .update(|s| s.recording_limit_minutes = 10)
            .expect("update");
        assert_eq!(SettingsStore::load(&dir).get().recording_limit_minutes, 10);
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}

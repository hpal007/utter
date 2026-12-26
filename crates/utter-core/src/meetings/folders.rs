//! Meeting folders: `folders.json` in the app's data folder, and the rules for filing. One folder
//! per meeting, or none, kept as the folder's id on the meeting's record. A folder may also take
//! in a repeating calendar event's later meetings on its own: its `series`. Reading and writing
//! the file is the app's; this holds only what it says and how it changes.

use serde::{Deserialize, Serialize};

use super::record::MeetingRecord;

/// The folders file's name in the app's data folder.
pub const FILE_NAME: &str = "folders.json";
/// The longest folder name, in characters.
pub const MAX_NAME: usize = 40;

/// Every folder, as `folders.json` holds them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folders {
    pub folders: Vec<Folder>,
}

/// One folder: an id fixed for good, its name, and the calendar series it takes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// `f-` and 6 lowercase hex characters.
    pub id: String,
    pub name: String,
    /// Calendar event identifiers whose later meetings go into this folder. One series is in at
    /// most one folder.
    #[serde(default)]
    pub series: Vec<String>,
}

impl Folders {
    /// The file's text read, or `None` when it is not a folders file.
    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }

    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    /// The folder called `name`, ignoring case and the spaces around it.
    pub fn named(&self, name: &str) -> Option<&Folder> {
        let wanted = name.trim().to_lowercase();
        self.folders
            .iter()
            .find(|folder| folder.name.to_lowercase() == wanted)
    }

    pub fn by_id(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.id == id)
    }

    /// The folders by name, A to Z, ignoring case.
    pub fn sorted(&self) -> Vec<&Folder> {
        let mut sorted: Vec<&Folder> = self.folders.iter().collect();
        sorted.sort_by_key(|folder| folder.name.to_lowercase());
        sorted
    }

    /// The error for a name that matches no folder, listing those there are.
    pub fn no_such(&self, name: &str) -> String {
        let names: Vec<&str> = self.sorted().iter().map(|f| f.name.as_str()).collect();
        if names.is_empty() {
            format!(
                "No folder \u{201C}{}\u{201D}; there are no folders yet.",
                name.trim()
            )
        } else {
            format!(
                "No folder \u{201C}{}\u{201D}; the folders are {}.",
                name.trim(),
                names.join(", ")
            )
        }
    }

    /// Makes a folder called `name` with the id `id`; refused for a name in use or out of
    /// bounds.
    pub fn make(&mut self, name: &str, id: String) -> Result<&Folder, String> {
        let name = self.free_name(name, None)?;
        self.folders.push(Folder {
            id,
            name,
            series: Vec::new(),
        });
        Ok(self.folders.last().expect("just pushed"))
    }

    /// Renames the folder called `name` to `new_name`; only the name changes.
    pub fn rename(&mut self, name: &str, new_name: &str) -> Result<&Folder, String> {
        let id = self
            .named(name)
            .ok_or_else(|| self.no_such(name))?
            .id
            .clone();
        let new_name = self.free_name(new_name, Some(&id))?;
        let folder = self
            .folders
            .iter_mut()
            .find(|folder| folder.id == id)
            .expect("found above");
        folder.name = new_name;
        Ok(folder)
    }

    /// Takes out the folder called `name`, its series rules with it.
    pub fn remove(&mut self, name: &str) -> Result<Folder, String> {
        let at = self
            .folders
            .iter()
            .position(|folder| folder.name.to_lowercase() == name.trim().to_lowercase())
            .ok_or_else(|| self.no_such(name))?;
        Ok(self.folders.remove(at))
    }

    /// The folder that takes in the calendar series `series`.
    pub fn for_series(&self, series: &str) -> Option<&Folder> {
        self.folders
            .iter()
            .find(|folder| folder.series.iter().any(|s| s == series))
    }

    /// The series joins the folder `id` and leaves any other.
    pub fn give_series(&mut self, id: &str, series: &str) {
        self.take_series(series);
        if let Some(folder) = self.folders.iter_mut().find(|folder| folder.id == id) {
            folder.series.push(series.to_owned());
        }
    }

    /// The series leaves every folder; whether it was in one.
    pub fn take_series(&mut self, series: &str) -> bool {
        let mut taken = false;
        for folder in &mut self.folders {
            let before = folder.series.len();
            folder.series.retain(|s| s != series);
            taken |= folder.series.len() != before;
        }
        taken
    }

    /// `name` trimmed, when it is 1 to [`MAX_NAME`] characters and no folder but `except` has it.
    fn free_name(&self, name: &str, except: Option<&str>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("A folder needs a name.".into());
        }
        if name.chars().count() > MAX_NAME {
            return Err(format!("A folder name is at most {MAX_NAME} characters."));
        }
        if let Some(taken) = self.named(name)
            && Some(taken.id.as_str()) != except
        {
            return Err(format!(
                "There is a folder \u{201C}{}\u{201D} already.",
                taken.name
            ));
        }
        Ok(name.to_owned())
    }
}

/// The folder a meeting starting now goes into: the one taking in its calendar series.
pub fn folder_at_start(folders: &Folders, series: Option<&str>) -> Option<String> {
    folders.for_series(series?).map(|folder| folder.id.clone())
}

/// Takes `record` out of the folder `id`; whether it was in it.
pub fn unfile(record: &mut MeetingRecord, id: &str) -> bool {
    if record.folder.as_deref() == Some(id) {
        record.folder = None;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Folders {
        let mut folders = Folders::default();
        folders.make("BlueFern", "f-000001".into()).expect("made");
        folders.make("Telaara", "f-000002".into()).expect("made");
        folders
    }

    #[test]
    fn names_are_unique_ignoring_case_and_bounded() {
        let mut folders = two();
        assert!(folders.make(" bluefern ", "f-000003".into()).is_err());
        assert!(folders.make("  ", "f-000003".into()).is_err());
        assert!(folders.make(&"x".repeat(41), "f-000003".into()).is_err());
        assert_eq!(
            folders
                .make(" 1:1s ", "f-000003".into())
                .expect("made")
                .name,
            "1:1s"
        );
        // Renaming to its own name in another case is fine; to another folder's is not.
        assert_eq!(
            folders.rename("BLUEFERN", "Bluefern").expect("renamed").id,
            "f-000001"
        );
        assert!(folders.rename("bluefern", "telaara").is_err());
        assert!(
            folders
                .rename("nobody", "x")
                .expect_err("refused")
                .contains("1:1s, Bluefern, Telaara")
        );
        // Read back as written.
        assert_eq!(Folders::from_json(&folders.to_json()), Some(folders));
        assert_eq!(Folders::from_json("not json"), None);
    }

    #[test]
    fn a_series_is_in_one_folder_at_most() {
        let mut folders = two();
        folders.give_series("f-000001", "event-a");
        folders.give_series("f-000002", "event-a");
        assert!(folders.by_id("f-000001").expect("there").series.is_empty());
        assert_eq!(
            folders.by_id("f-000002").expect("there").series,
            ["event-a"]
        );
        assert_eq!(
            folder_at_start(&folders, Some("event-a")).as_deref(),
            Some("f-000002")
        );
        assert_eq!(folder_at_start(&folders, Some("event-b")), None);
        assert_eq!(folder_at_start(&folders, None), None);
        assert!(folders.take_series("event-a"));
        assert_eq!(folder_at_start(&folders, Some("event-a")), None);
    }

    #[test]
    fn deleting_a_folder_takes_its_rules_and_unfiles_its_meetings() {
        let mut folders = two();
        folders.give_series("f-000001", "event-a");
        let gone = folders.remove("bluefern").expect("removed");
        assert_eq!(folder_at_start(&folders, Some("event-a")), None);
        let mut filed = MeetingRecord::new_call("2026-11-29-100000-AAAA".into(), 0);
        filed.folder = Some(gone.id.clone());
        let mut other = filed.clone();
        other.folder = Some("f-000002".into());
        assert!(unfile(&mut filed, &gone.id));
        assert!(!unfile(&mut other, &gone.id));
        assert_eq!(
            (filed.folder, other.folder.as_deref()),
            (None, Some("f-000002"))
        );
    }
}

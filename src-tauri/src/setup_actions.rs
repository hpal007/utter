//! What the window's Settings asks that only the app can do for it: what each setting takes,
//! and Claude Code and Claude Desktop connected to Utter through `utter mcp`
//! (`utter_common::agents`).

use std::path::{Path, PathBuf};

use utter_common::agents::{Agent, Link};
use utter_common::protocol::{AgentLink, SettingChoices};
use utter_common::settings::{Settings, allowed, file};
use utter_engines::models;

/// What each setting takes: for the two speech model settings the models offered, with the others
/// downloaded to `models_dir` after them, else the choices the file accepts.
pub fn setting_choices(models_dir: &Path) -> Vec<SettingChoices> {
    let defaults = file::to_file_form(&Settings::default());
    file::config_keys()
        .map(|key| {
            let rule = allowed::allowed(&key);
            let owned = |list: &[&str]| list.iter().map(|&c| c.to_owned()).collect();
            let choices = match key.as_str() {
                "model" | "meeting_model" => {
                    Some(speech_models(|spec| models::is_installed(models_dir, spec)))
                }
                "shortcuts.hold" => Some(crate::settings::hold_presets()),
                _ => rule.and_then(|rule| rule.choices_of()).map(owned),
            };
            SettingChoices {
                choices,
                takes: rule.map(|rule| rule.to_string()).unwrap_or_default(),
                default: file::form_get(&defaults, &key).cloned(),
                key,
            }
        })
        .collect()
}

/// The speech models to pick for dictation or meetings: the ones offered to everyone, then any
/// other on this computer, such as a trial installed by hand, as the menu bar lists it.
fn speech_models(installed: impl Fn(&models::ModelSpec) -> bool) -> Vec<String> {
    let others = models::CATALOG
        .iter()
        .filter(|spec| !allowed::OFFERED_MODELS.contains(&spec.id) && installed(spec))
        .map(|spec| spec.id);
    allowed::OFFERED_MODELS
        .into_iter()
        .chain(others)
        .map(str::to_owned)
        .collect()
}

/// Whether each agent reaches Utter, read from its files.
pub fn agent_links() -> Vec<AgentLink> {
    Agent::ALL
        .into_iter()
        .map(|agent| AgentLink {
            name: agent.name().to_owned(),
            link: link_name(agent.link()).to_owned(),
        })
        .collect()
}

fn link_name(link: Link) -> &'static str {
    match link {
        Link::On => "on",
        Link::SomeFolders => "some folders",
        Link::Off => "off",
        Link::Absent => "absent",
    }
}

/// Connects each agent on this computer not yet connected everywhere to the `utter` beside
/// the app; what was done, as Settings says it.
pub fn connect_agents() -> Result<String, String> {
    let exe = utter_beside_app()?;
    let said: Vec<String> = Agent::ALL
        .into_iter()
        .filter(|agent| matches!(agent.link(), Link::Off | Link::SomeFolders))
        .map(|agent| agent.connect(&exe).unwrap_or_else(|why| why))
        .collect();
    if !said.is_empty() {
        return Ok(said.join(" "));
    }
    Ok(
        if Agent::ALL
            .into_iter()
            .all(|agent| agent.link() == Link::Absent)
        {
            "Neither Claude Code nor Claude Desktop is on this computer.".to_owned()
        } else {
            "Claude is connected already.".to_owned()
        },
    )
}

/// Takes Utter out of the agent `name`'s servers for every session; what was done, as Settings
/// says it.
pub fn disconnect_agent(name: &str) -> Result<String, String> {
    Agent::named(name)
        .ok_or_else(|| format!("{name} is not one Utter connects to."))?
        .disconnect()
}

/// The `utter` command that rides beside the app's own binary (`Contents/MacOS/` in the bundle,
/// the install folder on Windows).
fn utter_beside_app() -> Result<PathBuf, String> {
    let app = std::env::current_exe().map_err(|error| error.to_string())?;
    let name = if cfg!(windows) { "utter.exe" } else { "utter" };
    let exe = app
        .parent()
        .map(|dir| dir.join(name))
        .ok_or("the app's folder is not known")?;
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(format!(
            "{} is not there; connect from the installed app",
            exe.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_says_what_it_takes_and_the_models_offer_their_list() {
        let choices = setting_choices(Path::new("/no/models/here"));
        assert!(choices.iter().all(|setting| !setting.takes.is_empty()));
        let default = |key: &str| {
            let setting = choices.iter().find(|s| s.key == key).expect("a setting");
            setting.default.clone()
        };
        assert_eq!(default("instruction_guard"), Some(true.into()));
        assert_eq!(default("cleanup_fallback"), None);
        let model = choices.iter().find(|s| s.key == "model").expect("model");
        assert_eq!(
            model.choices.as_deref(),
            Some(allowed::OFFERED_MODELS.map(str::to_owned).as_slice())
        );
        let hold = choices.iter().find(|s| s.key == "shortcuts.hold");
        assert_eq!(
            hold.and_then(|s| s.choices.clone()),
            Some(crate::settings::hold_presets())
        );
        let appearance = choices
            .iter()
            .find(|s| s.key == "appearance")
            .expect("appearance");
        assert_eq!(
            appearance.choices.as_deref(),
            Some(["system", "light", "dark"].map(str::to_owned).as_slice())
        );
    }

    #[test]
    fn an_offered_model_is_listed_once_installed_or_not() {
        let offered = allowed::OFFERED_MODELS.map(str::to_owned).to_vec();
        assert_eq!(speech_models(|_| false), offered);
        assert_eq!(speech_models(|_| true), offered);
    }
}

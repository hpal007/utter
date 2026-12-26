//! Claude Code and Claude Desktop connected to Utter through `utter mcp`, for Settings: whether
//! each is, connecting it and disconnecting it. Claude Code is told through its own
//! `claude mcp add` and `claude mcp remove`, as it keeps that list itself; Claude Desktop through
//! its config file, which it reads when it starts. Only the connection made for every session is
//! taken away: a folder's own stays, as that folder's settings.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value, json};

/// The name Utter goes by in each one's list of MCP servers.
const NAME: &str = "utter";

/// What `utter mcp` is given: the write tools too (a word, a note, a speaker's name, a
/// recording started or stopped); none of them deletes.
const ARGS: [&str; 2] = ["mcp", "--writes"];

/// How far an agent is connected to Utter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// In every session.
    On,
    /// Claude Code: in sessions in some folders only.
    SomeFolders,
    Off,
    /// The agent is not on this computer.
    Absent,
}

/// An agent that can use Utter's MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Code,
    Desktop,
}

impl Agent {
    pub const ALL: [Self; 2] = [Self::Code, Self::Desktop];

    pub fn name(self) -> &'static str {
        match self {
            Self::Code => "Claude Code",
            Self::Desktop => "Claude Desktop",
        }
    }

    /// Whether it is connected now, read from its files.
    pub fn link(self) -> Link {
        match self {
            Self::Code => {
                let file = code_config();
                let installed =
                    claude_program().is_some() || file.as_ref().is_some_and(|f| f.exists());
                code_link(file.and_then(|f| read_json(&f)).as_ref(), installed)
            }
            Self::Desktop => match desktop_dir() {
                Some(dir) if dir.is_dir() => {
                    desktop_link(read_json(&dir.join(DESKTOP_FILE)).as_ref())
                }
                _ => Link::Absent,
            },
        }
    }

    /// Connects it to `utter mcp` at `exe`: what to say, or why it did not.
    pub fn connect(self, exe: &Path) -> Result<String, String> {
        match self {
            Self::Code => connect_code(exe),
            Self::Desktop => connect_desktop(exe),
        }
    }

    /// Takes Utter out of its servers for every session: what to say, or why it did not.
    pub fn disconnect(self) -> Result<String, String> {
        match self {
            Self::Code => disconnect_code(),
            Self::Desktop => disconnect_desktop(),
        }
    }

    /// The agent named `name`, as [`Agent::name`] gives it.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|agent| agent.name() == name)
    }
}

/// Claude Code's own file, where `claude mcp add --scope user` writes: `~/.claude.json`, or in
/// `$CLAUDE_CONFIG_DIR` when that is set.
fn code_config() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir).join(".claude.json")),
        _ => dirs::home_dir().map(|home| home.join(".claude.json")),
    }
}

/// Claude Desktop's config file, in its folder.
const DESKTOP_FILE: &str = "claude_desktop_config.json";

/// Claude Desktop's folder: `~/Library/Application Support/Claude` on macOS,
/// `%APPDATA%\Claude` on Windows.
fn desktop_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("Claude"))
}

/// A JSON file's contents; `None` when it is missing or does not read.
fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Claude Code's link from its file: Utter among the servers of every session, or of some
/// folders' sessions.
fn code_link(config: Option<&Value>, installed: bool) -> Link {
    let has_utter = |at: &Value| at.get("mcpServers").and_then(|s| s.get(NAME)).is_some();
    match config {
        Some(config) if has_utter(config) => Link::On,
        Some(config)
            if config
                .get("projects")
                .and_then(Value::as_object)
                .is_some_and(|projects| projects.values().any(has_utter)) =>
        {
            Link::SomeFolders
        }
        _ if installed => Link::Off,
        _ => Link::Absent,
    }
}

/// Claude Desktop's link from its config file, with its folder there.
fn desktop_link(config: Option<&Value>) -> Link {
    if config
        .and_then(|config| config.get("mcpServers"))
        .and_then(|servers| servers.get(NAME))
        .is_some()
    {
        Link::On
    } else {
        Link::Off
    }
}

/// The `claude` program, the first of [`claude_places`] that has it; `None` when Claude Code is
/// not installed.
pub fn claude_program() -> Option<PathBuf> {
    claude_places(
        cfg!(windows),
        dirs::home_dir().as_deref(),
        std::env::var_os("PATH").as_deref(),
        dirs::config_dir().as_deref(),
    )
    .into_iter()
    .find(|place| place.is_file())
}

/// Where `claude` is looked for, in order: where Claude Code's own installer puts it, the
/// folders on `path`, then where a package manager does. On Windows that is `claude.exe` from
/// the installer and `claude.cmd` from npm, in `%APPDATA%\npm` (`appdata`) when the `PATH` has
/// lost it. An app opened from the Finder has no shell `PATH`, so the Mac also looks in
/// Homebrew's folders.
fn claude_places(
    windows: bool,
    home: Option<&Path>,
    path: Option<&OsStr>,
    appdata: Option<&Path>,
) -> Vec<PathBuf> {
    let names: &[&str] = if windows {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    let mut folders: Vec<PathBuf> = home
        .map(|home| home.join(".local").join("bin"))
        .into_iter()
        .collect();
    folders.extend(path.into_iter().flat_map(std::env::split_paths));
    if windows {
        folders.extend(appdata.map(|appdata| appdata.join("npm")));
    } else {
        folders.push("/opt/homebrew/bin".into());
        folders.push("/usr/local/bin".into());
    }
    folders.extend(home.map(|home| home.join(".claude").join("local")));
    folders
        .iter()
        .filter(|folder| !folder.as_os_str().is_empty())
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
        .collect()
}

/// `claude` to run, with no console window of its own on Windows, where the app has none.
fn claude_command(claude: PathBuf) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(claude);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// `claude mcp add --scope user utter -- <exe> mcp --writes`, for every session.
fn connect_code(exe: &Path) -> Result<String, String> {
    let claude = claude_program().ok_or("Claude Code: the `claude` command is not found.")?;
    let output = claude_command(claude)
        .args(["mcp", "add", "--scope", "user", NAME, "--"])
        .arg(exe)
        .args(ARGS)
        .output()
        .map_err(|e| format!("Claude Code: `claude` did not run: {e}"))?;
    if output.status.success() {
        return Ok("Claude Code is connected; new sessions have Utter's tools.".to_owned());
    }
    Err(format!(
        "Claude Code did not connect: {}",
        first_line(&output)
    ))
}

/// `claude mcp remove --scope user utter`: new sessions are without Utter's tools.
fn disconnect_code() -> Result<String, String> {
    let claude = claude_program().ok_or("Claude Code: the `claude` command is not found.")?;
    let output = claude_command(claude)
        .args(["mcp", "remove", "--scope", "user", NAME])
        .output()
        .map_err(|e| format!("Claude Code: `claude` did not run: {e}"))?;
    if output.status.success() {
        return Ok(
            "Claude Code is disconnected; new sessions are without Utter's tools.".to_owned(),
        );
    }
    Err(format!(
        "Claude Code did not disconnect: {}",
        first_line(&output)
    ))
}

/// The first line `claude` said, on stderr or else stdout.
fn first_line(output: &std::process::Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr);
    said.lines()
        .chain(
            std::str::from_utf8(&output.stdout)
                .unwrap_or_default()
                .lines(),
        )
        .find(|line| !line.trim().is_empty())
        .unwrap_or("no reason given")
        .trim()
        .to_owned()
}

/// Utter added to Claude Desktop's file, which is written whole again.
fn connect_desktop(exe: &Path) -> Result<String, String> {
    let (dir, config) = desktop_config()?;
    write_desktop(&dir, &with_utter(config, exe)?)?;
    Ok("Claude Desktop is connected; quit and open it again for Utter's tools.".to_owned())
}

/// Utter taken out of Claude Desktop's file, which is written whole again.
fn disconnect_desktop() -> Result<String, String> {
    let (dir, config) = desktop_config()?;
    write_desktop(&dir, &without_utter(config)?)?;
    Ok("Claude Desktop is disconnected; quit and open it again to drop Utter's tools.".to_owned())
}

/// Claude Desktop's folder and its config, empty when the file is missing or blank.
fn desktop_config() -> Result<(PathBuf, Value), String> {
    let dir = desktop_dir().ok_or("Claude Desktop's folder is unknown on this computer.")?;
    let file = dir.join(DESKTOP_FILE);
    let config = match std::fs::read_to_string(&file) {
        Ok(text) if text.trim().is_empty() => Value::Object(Map::new()),
        Ok(text) => serde_json::from_str(&text).map_err(|_| {
            format!(
                "{} does not read as JSON; it is left as it is.",
                file.display()
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Object(Map::new()),
        Err(e) => return Err(format!("{} did not read: {e}", file.display())),
    };
    Ok((dir, config))
}

/// Writes `config` as Claude Desktop's file in `dir`: beside it, then moved over it, so Claude
/// Desktop never reads half a file.
fn write_desktop(dir: &Path, config: &Value) -> Result<(), String> {
    let file = dir.join(DESKTOP_FILE);
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    let partial = dir.join(format!("{DESKTOP_FILE}.utter"));
    std::fs::write(&partial, text + "\n")
        .and_then(|()| std::fs::rename(&partial, &file))
        .map_err(|e| format!("{} was not written: {e}", file.display()))
}

/// `config` with Utter among its `mcpServers`, the rest as it was.
fn with_utter(mut config: Value, exe: &Path) -> Result<Value, String> {
    let refused = || "Claude Desktop's config is not shaped as expected; it is left as it is.";
    let servers = config
        .as_object_mut()
        .ok_or_else(refused)?
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(refused)?;
    servers.insert(
        NAME.to_owned(),
        json!({ "command": exe.to_string_lossy(), "args": ARGS }),
    );
    Ok(config)
}

/// `config` without Utter among its `mcpServers`, the rest as it was.
fn without_utter(mut config: Value) -> Result<Value, String> {
    let refused = || "Claude Desktop's config is not shaped as expected; it is left as it is.";
    if let Some(servers) = config
        .as_object_mut()
        .ok_or_else(refused)?
        .get_mut("mcpServers")
    {
        servers.as_object_mut().ok_or_else(refused)?.remove(NAME);
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_code_is_connected_everywhere_in_some_folders_or_not() {
        let everywhere = json!({ "mcpServers": { "utter": { "command": "utter" } } });
        assert_eq!(code_link(Some(&everywhere), true), Link::On);
        let one_folder = json!({
            "mcpServers": {},
            "projects": { "/dev/utter": { "mcpServers": { "utter": {} } }, "/dev/other": {} }
        });
        assert_eq!(code_link(Some(&one_folder), true), Link::SomeFolders);
        let other = json!({ "mcpServers": { "playwright": {} } });
        assert_eq!(code_link(Some(&other), true), Link::Off);
        assert_eq!(code_link(None, true), Link::Off);
        assert_eq!(code_link(None, false), Link::Absent);
    }

    #[test]
    fn claude_desktop_is_connected_when_its_file_names_utter() {
        assert_eq!(
            desktop_link(Some(&json!({ "mcpServers": { "utter": {} } }))),
            Link::On
        );
        assert_eq!(desktop_link(Some(&json!({ "preferences": {} }))), Link::Off);
        assert_eq!(desktop_link(None), Link::Off);
    }

    #[test]
    fn connecting_claude_desktop_keeps_the_rest_of_its_file() {
        let config = json!({
            "preferences": { "sidebarMode": "epitaxy" },
            "mcpServers": { "playwright": { "command": "npx" } }
        });
        let exe = Path::new("/Applications/Utter.app/Contents/MacOS/utter");
        let config = with_utter(config, exe).expect("added");
        assert_eq!(config["preferences"]["sidebarMode"], "epitaxy");
        assert_eq!(config["mcpServers"]["playwright"]["command"], "npx");
        assert_eq!(
            config["mcpServers"]["utter"],
            json!({
                "command": "/Applications/Utter.app/Contents/MacOS/utter",
                "args": ["mcp", "--writes"]
            })
        );
        let fresh = with_utter(json!({}), exe).expect("added");
        assert_eq!(fresh["mcpServers"]["utter"]["args"][0], "mcp");
    }

    #[test]
    fn disconnecting_claude_desktop_keeps_the_rest_of_its_file() {
        let config = json!({
            "preferences": { "sidebarMode": "epitaxy" },
            "mcpServers": { "playwright": { "command": "npx" }, "utter": { "command": "utter" } }
        });
        let config = without_utter(config).expect("taken out");
        assert_eq!(config["preferences"]["sidebarMode"], "epitaxy");
        assert_eq!(config["mcpServers"]["playwright"]["command"], "npx");
        assert!(config["mcpServers"].get("utter").is_none());
        assert_eq!(
            without_utter(json!({})).expect("nothing to take"),
            json!({})
        );
    }

    #[test]
    fn claude_is_looked_for_where_its_installers_put_it_then_on_the_path() {
        let home = Path::new("home");
        let path = std::env::join_paths(["usr", "bin"]).expect("joined");
        assert_eq!(
            claude_places(false, Some(home), Some(&path), None),
            [
                home.join(".local").join("bin").join("claude"),
                Path::new("usr").join("claude"),
                Path::new("bin").join("claude"),
                Path::new("/opt/homebrew/bin").join("claude"),
                Path::new("/usr/local/bin").join("claude"),
                home.join(".claude").join("local").join("claude"),
            ]
        );
        let appdata = Path::new("roaming");
        let both = |folder: PathBuf| [folder.join("claude.exe"), folder.join("claude.cmd")];
        let expected: Vec<PathBuf> = [
            home.join(".local").join("bin"),
            "usr".into(),
            "bin".into(),
            appdata.join("npm"),
            home.join(".claude").join("local"),
        ]
        .into_iter()
        .flat_map(both)
        .collect();
        assert_eq!(
            claude_places(true, Some(home), Some(&path), Some(appdata)),
            expected
        );
        assert_eq!(claude_places(true, None, None, None), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_file_of_another_shape_is_not_changed() {
        let exe = Path::new("/utter");
        assert!(with_utter(json!([]), exe).is_err());
        assert!(with_utter(json!({ "mcpServers": [] }), exe).is_err());
    }
}

//! Claude Code's sign-in, for summaries on the Claude plan: whether the last write-up found it
//! signed out or expired, which the menu bar's or tray's menu then shows, and opening a window
//! on `claude auth login` to sign in again: Terminal on macOS, a console window on Windows.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::AppHandle;

/// Whether the last request to Claude on the plan found Claude Code signed out.
static SIGNED_OUT: AtomicBool = AtomicBool::new(false);

/// What Claude Code says when it is signed out or its sign-in has expired.
const SIGNED_OUT_WORDS: [&str; 4] = [
    "Failed to authenticate",
    "Please run /login",
    "Not logged in",
    "Invalid API key",
];

/// Whether `why`, what Claude Code said when a request failed, is that it is signed out or its
/// sign-in expired, which signing in again mends.
pub fn is_signed_out(why: &str) -> bool {
    SIGNED_OUT_WORDS.iter().any(|words| why.contains(words))
}

/// Records whether the last request to Claude found it signed out, and has the menu read it.
pub fn noted(signed_out: bool) {
    if SIGNED_OUT.swap(signed_out, Ordering::SeqCst) != signed_out {
        crate::tray::nudge();
    }
}

/// Whether the last request to Claude found it signed out.
pub fn signed_out() -> bool {
    SIGNED_OUT.load(Ordering::SeqCst)
}

/// Opens a window on `claude auth login`.
pub fn open(app: &AppHandle) -> Result<(), String> {
    let program = utter_common::agents::claude_program()
        .ok_or("Claude Code is not installed: see https://code.claude.com.")?;
    #[cfg(windows)]
    {
        let _ = app;
        open_console(&program)
    }
    #[cfg(not(windows))]
    open_terminal(app, &program)
}

/// Runs `claude auth login` in a console window of its own, which closes when it is done. The
/// app, opened from the Start menu, has no standard handles to hand on, so `claude` reads and
/// writes the new console.
#[cfg(windows)]
fn open_console(program: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    /// The new process gets a console window of its own.
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    std::process::Command::new(program)
        .args(["auth", "login"])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map_err(|error| format!("Claude Code\u{2019}s sign-in could not be opened: {error}"))?;
    tracing::info!("opened a console window on claude auth login");
    Ok(())
}

/// Opens Terminal on `claude auth login`, through a `.command` file in the app's data folder.
#[cfg(not(windows))]
fn open_terminal(app: &AppHandle, program: &Path) -> Result<(), String> {
    use tauri::Manager;
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|error| error.to_string())?;
    let file = dir.join("claude-login.command");
    std::fs::write(&file, script(program))
        .map_err(|error| format!("{} could not be written: {error}", file.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("{} could not be made runnable: {error}", file.display()))?;
    }
    let opened = std::process::Command::new("open")
        .arg(&file)
        .status()
        .map_err(|error| format!("Terminal could not be opened: {error}"))?;
    if !opened.success() {
        return Err("Terminal could not be opened.".into());
    }
    tracing::info!("opened Terminal on claude auth login");
    Ok(())
}

/// The script Terminal runs: `claude auth login`, with `program` quoted for the shell.
#[cfg(not(windows))]
fn script(program: &Path) -> String {
    let quoted = program.display().to_string().replace('\'', r"'\''");
    format!("#!/bin/sh\n'{quoted}' auth login\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Claude Code says when signed out or expired is told from other failures.
    #[test]
    fn a_sign_in_that_expired_is_told_from_other_failures() {
        assert!(is_signed_out(
            "Claude Code: Failed to authenticate: this login reached its time limit and cannot \
             be renewed. Run `claude auth login` to sign in again"
        ));
        assert!(is_signed_out(
            "Claude Code: Invalid API key \u{b7} Please run /login"
        ));
        assert!(!is_signed_out(
            "Claude Code is not installed: see https://code.claude.com, then sign in with \
             `claude auth login`."
        ));
        assert!(!is_signed_out("Claude Code took longer than 180 s."));
    }

    #[cfg(not(windows))]
    #[test]
    fn the_script_runs_claude_auth_login_quoted() {
        assert_eq!(
            script(Path::new("/Users/a b/.local/bin/claude")),
            "#!/bin/sh\n'/Users/a b/.local/bin/claude' auth login\n"
        );
        assert_eq!(
            script(Path::new("/x/it's/claude")),
            "#!/bin/sh\n'/x/it'\\''s/claude' auth login\n"
        );
    }
}

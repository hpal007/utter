//! Utter's version, from git: `0.2.<commits in HEAD's history>`, and HEAD's short commit. Each
//! commit raises it, so every build of a new commit says which one it is.

use std::process::Command;

fn main() {
    let shallow = git(&["rev-parse", "--is-shallow-repository"]);
    assert!(
        shallow == "false",
        "Utter's version counts the commits in git's history, and this clone has only part of it: \
         fetch it whole (`git fetch --unshallow`, or `fetch-depth: 0` in CI)"
    );
    let count = git(&["rev-list", "--count", "HEAD"]);
    let commit = git(&["rev-parse", "--short=7", "HEAD"]);
    println!("cargo:rustc-env=UTTER_VERSION=0.2.{count}");
    println!("cargo:rustc-env=UTTER_COMMIT={commit}");
    // HEAD names the branch; logs/HEAD changes with every commit, checkout and reset.
    for path in ["HEAD", "logs/HEAD"] {
        println!(
            "cargo:rerun-if-changed={}",
            git(&["rev-parse", "--git-path", path])
        );
    }
}

/// What `git args` prints, trimmed. Utter is built from a git checkout; anything else stops the
/// build and says why.
fn git(args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("Utter's version comes from git, which did not run: {e}"));
    assert!(
        output.status.success(),
        "Utter's version comes from git; `git {}` failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

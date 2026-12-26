//! Says whether secure input is on and who holds it; with `--hold`, turns it on for this
//! process first and turns it off again, so the holder read can be checked against our own
//! pid; `HOLD_SECONDS=<n>` keeps it on that long, to look with `ioreg -l -w 0`. The
//! Mac only.
//!
//! `cargo run -p utter-platform --example secure_input_probe -- [--hold]`

#![allow(clippy::print_stdout)]

use utter_platform::context;

#[cfg(target_os = "macos")]
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

fn report() {
    let holder = context::secure_input_holder();
    println!(
        "secure input {}, holder {:?} (pid {:?})",
        if context::secure_input() { "on" } else { "off" },
        holder.as_ref().and_then(|h| h.name.as_deref()),
        holder.as_ref().map(|h| h.pid),
    );
}

fn main() {
    report();
    #[cfg(target_os = "macos")]
    if std::env::args().any(|a| a == "--hold") {
        println!("this process is pid {}", std::process::id());
        // SAFETY: no arguments; secure input is held by this process until it is disabled.
        unsafe { EnableSecureEventInput() };
        report();
        if let Some(seconds) = std::env::var("HOLD_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
        {
            std::thread::sleep(std::time::Duration::from_secs(seconds));
        }
        // SAFETY: as above, balancing the enable.
        unsafe { DisableSecureEventInput() };
        report();
    }
}

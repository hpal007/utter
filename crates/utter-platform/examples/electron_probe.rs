//! Starts the Electron watcher and runs the main run loop for a while, logging each Electron app
//! it asks for its accessibility tree: those running now, then any launched or brought forward
//! meanwhile. The Mac only.
//!
//! `cargo run -p utter-platform --example electron_probe -- [seconds]`

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("utter_platform=info")
        .try_init();
    let seconds: f64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(10.0);
    utter_platform::context::watch_electron_apps();
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSDate, NSRunLoop};
        NSRunLoop::mainRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = seconds;
}

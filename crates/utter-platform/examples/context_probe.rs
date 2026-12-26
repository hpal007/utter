//! Waits a few seconds for another app's text field to be focused, then reports what the
//! context read, the delivery target and the correction watch's read saw there: the app, the
//! field's role and rule, and the lengths read, never the text.
//!
//! `cargo run -p utter-platform --example context_probe -- [seconds]`

#![allow(clippy::print_stdout)]

use std::time::{Duration, Instant};
use utter_platform::context;

fn main() {
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    println!("Click into a text field within {seconds} s…");
    std::thread::sleep(Duration::from_secs(seconds));
    let Some(app) = context::front_app() else {
        println!("no app in front");
        return;
    };
    println!("app: {:?} ({:?}), pid {}", app.name, app.id, app.pid);
    let started = Instant::now();
    let text = context::read_around_cursor(&app, 400, true, context::READ_BUDGET);
    println!(
        "context: how {}, found {}, editable {}, secure {}, before {} chars, after {} chars, selected {} chars, {} strings harvested, {} ms",
        text.how,
        text.found,
        text.editable,
        text.secure == Some(true),
        text.before.chars().count(),
        text.after.chars().count(),
        text.selected.chars().count(),
        text.harvested.len(),
        started.elapsed().as_millis()
    );
    let started = Instant::now();
    match context::target(true) {
        Some(target) => {
            println!(
                "target: {:?}, role {:?}, framework {:?}, rule {}, {} ms",
                target.editable,
                target.kind.role,
                target.kind.framework,
                target.kind.why,
                started.elapsed().as_millis()
            );
            let read = context::read_back(&target, "x");
            println!(
                "read back: how {}, range {:?} chars, value {:?} chars",
                read.how,
                read.at_range.map(|t| t.chars().count()),
                read.whole_value.map(|t| t.chars().count())
            );
            let started = Instant::now();
            let field = context::read_field(&target, 400);
            println!(
                "field again: how {}, held {}, focused {:?}, secure {}, around {} chars, tail {} chars, {} ms",
                field.how,
                field.held,
                field.focused,
                field.secure,
                field.around.chars().count(),
                field.tail.chars().count(),
                started.elapsed().as_millis()
            );
        }
        None => println!("target: none"),
    }
    let apps = context::running_apps();
    println!("{} apps with a window", apps.len());
}

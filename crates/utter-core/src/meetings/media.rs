//! Which playing apps a meeting pauses when it starts (music, video), so their sound stays out
//! of the recording, and whether they may resume at the end. Apps are named by macOS bundle id
//! or Windows media-session app id.

use super::call_apps;

/// The apps in `playing` to pause, each once by canonical id. Leaves out Utter and system
/// processes, apps that are always a call, and every app in `in_call` (apps using the
/// microphone, such as a browser showing the call).
pub fn to_pause(playing: &[String], in_call: &[String]) -> Vec<String> {
    let in_call: Vec<String> = in_call
        .iter()
        .map(|id| call_apps::canonical_id(id))
        .collect();
    let mut apps: Vec<String> = Vec::new();
    for raw in playing {
        let id = call_apps::canonical_id(raw);
        if id.is_empty()
            || call_apps::is_ignored(raw)
            || call_apps::is_ignored(&id)
            || call_apps::always_a_call(&id)
            || in_call.contains(&id)
            || apps.contains(&id)
        {
            continue;
        }
        apps.push(id);
    }
    apps
}

/// Whether the apps a meeting paused may resume at its end: only when nothing else is playing
/// (`playing_now` is `to_pause` of what plays now), since something playing means the person
/// started it.
pub fn may_resume(paused: &[String], playing_now: &[String]) -> bool {
    !paused.is_empty() && playing_now.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn music_is_paused_and_the_call_and_utter_are_left_alone() {
        let playing = ids(&[
            "com.spotify.client",
            "us.zoom.xos",
            "com.harishchandrapal.utterx.dev",
            "com.apple.audio.SandboxHelper",
        ]);
        assert_eq!(to_pause(&playing, &[]), ids(&["com.spotify.client"]));
    }

    #[test]
    fn a_browser_showing_the_call_is_left_alone_and_one_playing_video_is_paused() {
        let playing = ids(&["com.google.Chrome.helper", "com.apple.WebKit.GPU"]);
        let in_call = ids(&["com.google.Chrome"]);
        assert_eq!(to_pause(&playing, &in_call), ids(&["com.apple.Safari"]));
    }

    #[test]
    fn each_app_is_paused_once() {
        let playing = ids(&["com.apple.Music", "com.apple.Music"]);
        assert_eq!(to_pause(&playing, &[]), ids(&["com.apple.Music"]));
    }

    #[test]
    fn nothing_plays_again_when_something_else_plays_or_nothing_was_paused() {
        let paused = ids(&["com.apple.Music"]);
        assert!(may_resume(&paused, &[]));
        assert!(!may_resume(&paused, &ids(&["com.spotify.client"])));
        assert!(!may_resume(&[], &[]));
    }
}

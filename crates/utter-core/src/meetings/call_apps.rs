//! Which apps holding the microphone count as a call, their display names, and when a call's
//! app has let go of the microphone. Apps are named by macOS bundle id, or on Windows by
//! lower-cased executable name.

/// Bundle identifier or executable name → display name. An app's first entry gives its icon.
const CATALOG: [(&str, &str); 35] = [
    ("com.microsoft.teams", "Microsoft Teams"),
    ("com.microsoft.teams2", "Microsoft Teams"),
    ("us.zoom.xos", "Zoom"),
    ("com.tinyspeck.slackmacgap", "Slack"),
    ("com.apple.FaceTime", "FaceTime"),
    ("Cisco-Systems.Spark", "Webex"),
    ("com.webex.meetingmanager", "Webex"),
    ("com.cisco.webexmeetingsapp", "Webex"),
    ("com.hnc.Discord", "Discord"),
    ("com.skype.skype", "Skype"),
    ("net.whatsapp.WhatsApp", "WhatsApp"),
    ("com.google.Chrome", "Chrome"),
    ("com.google.Chrome.beta", "Chrome"),
    ("com.microsoft.edgemac", "Edge"),
    ("com.apple.Safari", "Safari"),
    ("org.mozilla.firefox", "Firefox"),
    ("com.brave.Browser", "Brave"),
    ("company.thebrowser.Browser", "Arc"),
    ("ms-teams.exe", "Microsoft Teams"),
    ("teams.exe", "Microsoft Teams"),
    ("zoom.exe", "Zoom"),
    ("slack.exe", "Slack"),
    ("webex.exe", "Webex"),
    ("ciscocollabhost.exe", "Webex"),
    ("webexhost.exe", "Webex"),
    ("atmgr.exe", "Webex"),
    ("discord.exe", "Discord"),
    ("skype.exe", "Skype"),
    ("whatsapp.exe", "WhatsApp"),
    ("whatsapp.root.exe", "WhatsApp"),
    ("chrome.exe", "Chrome"),
    ("msedge.exe", "Edge"),
    ("firefox.exe", "Firefox"),
    ("brave.exe", "Brave"),
    ("arc.exe", "Arc"),
];

/// Processes that hold the microphone for an app in the catalog, mapped to that app.
const ALIASES: [(&str, &str); 2] = [
    ("com.apple.WebKit.GPU", "com.apple.Safari"),
    ("org.mozilla.plugincontainer", "org.mozilla.firefox"),
];

/// Holders that are never a call: this app, and the system's own speech and assistant daemons.
const IGNORED_PREFIXES: [&str; 9] = [
    "com.harishchandrapal.utter",
    "com.apple.CoreSpeech",
    "com.apple.SpeechRecognitionCore",
    "com.apple.siri",
    "com.apple.Siri",
    "com.apple.assistant",
    "com.apple.corespeechd",
    "com.apple.audio.",
    "com.apple.controlcenter",
];

/// Browsers in the catalog, named for the service only when a tab shows a meeting room.
pub const BROWSERS: [&str; 12] = [
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.microsoft.edgemac",
    "com.apple.Safari",
    "org.mozilla.firefox",
    "com.brave.Browser",
    "company.thebrowser.Browser",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "arc.exe",
];

/// What a call carried by the Mac's own calling (`com.apple.avconferenced`) is called.
pub const PHONE_CALL: &str = "Phone call";

/// What meetings recorded before 0.1.854 keep as that name.
const PHONE_CALL_BEFORE: &str = "FaceTime or Phone";

/// System processes that carry a call for another app.
const SYSTEM_CALLS: [(&str, &str); 1] = [("com.apple.avconferenced", PHONE_CALL)];

fn lookup(table: &[(&str, &'static str)], id: &str) -> Option<&'static str> {
    table
        .iter()
        .find(|(key, _)| *key == id)
        .map(|(_, value)| *value)
}

/// Whether `id` is never a call.
pub fn is_ignored(id: &str) -> bool {
    IGNORED_PREFIXES.iter().any(|prefix| id.starts_with(prefix))
}

/// Whether `id` is a browser in the catalog.
pub fn is_browser(id: &str) -> bool {
    BROWSERS.contains(&id)
}

/// The identifier a microphone holder stands for: trailing components dropped until the catalog
/// matches, or, for an app not in the catalog, only trailing helper components dropped.
pub fn canonical_id(id: &str) -> String {
    if let Some(alias) = lookup(&ALIASES, id) {
        return alias.to_owned();
    }
    let mut candidate = id;
    while lookup(&CATALOG, candidate).is_none() {
        let Some(dot) = candidate.rfind('.') else {
            break;
        };
        candidate = &candidate[..dot];
    }
    if lookup(&CATALOG, candidate).is_some() {
        return candidate.to_owned();
    }
    let mut trimmed = id;
    while let Some(dot) = trimmed.rfind('.')
        && trimmed[dot + 1..].to_lowercase().contains("helper")
    {
        trimmed = &trimmed[..dot];
    }
    trimmed.to_owned()
}

/// A name for an app the catalog does not know, from its identifier: the last component, so
/// `com.example.Caller` reads as "Caller".
pub fn fallback_name(id: &str) -> String {
    match id.split('.').rfind(|part| !part.is_empty()) {
        Some(last) => last.to_owned(),
        None => id.to_owned(),
    }
}

/// Whether the app is always a call: a catalog app that is not a browser, or a system call
/// process.
pub fn always_a_call(id: &str) -> bool {
    (lookup(&CATALOG, id).is_some() && !is_browser(id)) || lookup(&SYSTEM_CALLS, id).is_some()
}

/// The catalog's or the system call's name for `id`.
pub fn display_name(id: &str) -> Option<&'static str> {
    lookup(&CATALOG, id).or_else(|| lookup(&SYSTEM_CALLS, id))
}

/// The app whose icon stands for a call app named `name` (a meeting keeps only the name): the
/// catalog's first app of that name, and Phone for the Mac's own calls, which may also be
/// FaceTime. `None` for a name the catalog does not give, such as a service in a browser.
pub fn icon_app(name: &str) -> Option<&'static str> {
    if name == PHONE_CALL || name == PHONE_CALL_BEFORE {
        return Some("com.apple.mobilephone");
    }
    CATALOG
        .iter()
        .find(|(_, shown)| *shown == name)
        .map(|(id, _)| *id)
}

/// The app whose icon stands for a call app named `name` on Windows: the catalog's first
/// executable of that name. `None` for a name the catalog does not give.
pub fn windows_icon_app(name: &str) -> Option<&'static str> {
    CATALOG
        .iter()
        .find(|(id, shown)| *shown == name && id.ends_with(".exe"))
        .map(|(id, _)| *id)
}

/// How many ancestors of a Windows process taking microphone input are looked at for the app it
/// works for.
pub const WINDOWS_ANCESTORS: usize = 4;

/// A Windows process, as one link of a microphone holder's ancestry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsProcess {
    /// The executable's file name.
    pub executable: String,
    /// When it started, on any one clock; `None` when it could not be read.
    pub started: Option<u64>,
}

/// The app a Windows process taking microphone input stands for, given the process and then its
/// ancestors, nearest first: the nearest in the catalog, so a helper (WebView2 in the new Teams
/// and WhatsApp, a helper Zoom or Slack starts) counts as its app; otherwise the process's own
/// executable. The walk stops at an ancestor not known to have started before its child: its
/// process id was then reused by an unrelated process. `None` for no process or no name.
pub fn windows_holder(ancestry: &[WindowsProcess]) -> Option<String> {
    let own = ancestry.first()?.executable.trim().to_lowercase();
    if own.is_empty() {
        return None;
    }
    if lookup(&CATALOG, &own).is_some() {
        return Some(own);
    }
    for pair in ancestry.windows(2).take(WINDOWS_ANCESTORS) {
        let [child, parent] = pair else { break };
        let before = matches!(
            (parent.started, child.started),
            (Some(parent), Some(child)) if parent <= child
        );
        if !before {
            break;
        }
        let executable = parent.executable.trim().to_lowercase();
        if lookup(&CATALOG, &executable).is_some() {
            return Some(executable);
        }
    }
    Some(own)
}

/// Decides when the recording's call app has let go of the microphone: once the release lasts
/// across two polls.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CallEndDebounce {
    released_at: Option<f64>,
}

impl CallEndDebounce {
    /// Seconds a release must last; long enough to span the next poll.
    pub const HOLD: f64 = 1.5;

    /// True once the release has lasted `HOLD`; `now` is seconds on any steady clock.
    pub fn observe(&mut self, holding: bool, now: f64) -> bool {
        if holding {
            self.released_at = None;
            return false;
        }
        match self.released_at {
            None => {
                self.released_at = Some(now);
                false
            }
            Some(at) => now - at >= Self::HOLD,
        }
    }

    pub fn reset(&mut self) {
        self.released_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_are_named_and_sorted_into_calls() {
        assert!(display_name("us.zoom.xos").is_some());
        assert_eq!(
            display_name("com.microsoft.teams2"),
            Some("Microsoft Teams")
        );
        assert_eq!(display_name("com.harishchandrapal.utter"), None);
        assert_eq!(display_name("com.apple.VoiceMemos"), None);
        for (helper, app) in [
            ("com.brave.Browser.helper", "com.brave.Browser"),
            ("com.google.Chrome.helper.renderer", "com.google.Chrome"),
            (
                "com.tinyspeck.slackmacgap.helper",
                "com.tinyspeck.slackmacgap",
            ),
            ("com.apple.WebKit.GPU", "com.apple.Safari"),
            ("org.mozilla.plugincontainer", "org.mozilla.firefox"),
            ("us.zoom.xos", "us.zoom.xos"),
            ("com.apple.CoreSpeech", "com.apple.CoreSpeech"),
            ("net.whatsapp.WhatsApp.helper", "net.whatsapp.WhatsApp"),
        ] {
            assert_eq!(canonical_id(helper), app, "{helper}");
        }
        for app in [
            "us.zoom.xos",
            "com.microsoft.teams",
            "com.microsoft.teams2",
            "com.apple.FaceTime",
            "com.tinyspeck.slackmacgap",
            "com.hnc.Discord",
            "Cisco-Systems.Spark",
            "net.whatsapp.WhatsApp",
            "com.apple.avconferenced",
        ] {
            assert!(always_a_call(app), "{app}");
        }
        for browser in BROWSERS {
            assert!(!always_a_call(browser), "{browser}");
            assert!(display_name(browser).is_some(), "{browser}");
        }
        assert!(!always_a_call("ru.keepcoder.Telegram"));
        assert!(!always_a_call("com.electron.wispr-flow"));
        assert_eq!(fallback_name("net.whatsapp.WhatsApp"), "WhatsApp");
        assert!(!is_ignored("net.whatsapp.WhatsApp"));
        assert!(is_ignored("com.apple.CoreSpeech"));
        assert!(is_ignored("com.harishchandrapal.utter.dev"));
        assert!(is_ignored("com.harishchandrapal.utterx.dev"));
        assert!(!is_ignored("com.apple.FaceTime"));
        assert!(!is_ignored("com.apple.Safari"));
        assert_eq!(display_name("com.apple.avconferenced"), Some("Phone call"));
    }

    #[test]
    fn windows_call_apps_are_named_and_sorted_into_calls() {
        for (app, name) in [
            ("ms-teams.exe", "Microsoft Teams"),
            ("teams.exe", "Microsoft Teams"),
            ("zoom.exe", "Zoom"),
            ("slack.exe", "Slack"),
            ("ciscocollabhost.exe", "Webex"),
            ("discord.exe", "Discord"),
            ("whatsapp.root.exe", "WhatsApp"),
        ] {
            assert_eq!(canonical_id(app), app, "{app}");
            assert!(always_a_call(app), "{app}");
            assert_eq!(display_name(app), Some(name), "{app}");
        }
        for browser in ["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe"] {
            assert_eq!(canonical_id(browser), browser);
            assert!(is_browser(browser), "{browser}");
            assert!(!always_a_call(browser), "{browser}");
        }
        for other in [
            "msedgewebview2.exe",
            "utter.exe",
            "obs64.exe",
            "spotify.exe",
        ] {
            assert_eq!(canonical_id(other), other);
            assert!(!always_a_call(other), "{other}");
            assert!(!is_browser(other), "{other}");
        }
    }

    fn process(executable: &str, started: Option<u64>) -> WindowsProcess {
        WindowsProcess {
            executable: executable.into(),
            started,
        }
    }

    #[test]
    fn a_windows_helper_counts_as_the_app_that_started_it() {
        // The new Teams takes the microphone in a WebView2 process two levels down.
        let teams = [
            process("msedgewebview2.exe", Some(30)),
            process("msedgewebview2.exe", Some(20)),
            process("ms-teams.exe", Some(10)),
            process("explorer.exe", Some(1)),
        ];
        assert_eq!(windows_holder(&teams).as_deref(), Some("ms-teams.exe"));
        let zoom = [
            process("CptHost.exe", Some(5)),
            process("Zoom.exe", Some(4)),
        ];
        assert_eq!(windows_holder(&zoom).as_deref(), Some("zoom.exe"));
        // A browser is itself, whatever started it.
        let chrome = [
            process("chrome.exe", Some(9)),
            process("slack.exe", Some(1)),
        ];
        assert_eq!(windows_holder(&chrome).as_deref(), Some("chrome.exe"));
        let own = [
            process("Utter.exe", Some(9)),
            process("explorer.exe", Some(1)),
        ];
        assert_eq!(windows_holder(&own).as_deref(), Some("utter.exe"));
        assert_eq!(windows_holder(&[]), None);
        assert_eq!(windows_holder(&[process(" ", Some(1))]), None);
    }

    #[test]
    fn a_windows_ancestor_is_trusted_only_when_it_started_first() {
        // The parent's id now belongs to a Zoom process started after the holder.
        let reused = [
            process("obs64.exe", Some(10)),
            process("zoom.exe", Some(50)),
        ];
        assert_eq!(windows_holder(&reused).as_deref(), Some("obs64.exe"));
        let unread = [process("helper.exe", Some(10)), process("zoom.exe", None)];
        assert_eq!(windows_holder(&unread).as_deref(), Some("helper.exe"));
        let unread_child = [process("helper.exe", None), process("zoom.exe", Some(1))];
        assert_eq!(windows_holder(&unread_child).as_deref(), Some("helper.exe"));
        let mut deep = vec![process("helper.exe", Some(100))];
        for level in 0..WINDOWS_ANCESTORS {
            deep.push(process("host.exe", Some(90 - level as u64)));
        }
        deep.push(process("zoom.exe", Some(1)));
        assert_eq!(
            windows_holder(&deep).as_deref(),
            Some("helper.exe"),
            "too far up"
        );
    }

    #[test]
    fn a_call_app_name_finds_the_app_for_its_icon() {
        assert_eq!(windows_icon_app("Microsoft Teams"), Some("ms-teams.exe"));
        assert_eq!(windows_icon_app("WhatsApp"), Some("whatsapp.exe"));
        assert_eq!(windows_icon_app("Google Meet"), None);
        assert_eq!(icon_app("WhatsApp"), Some("net.whatsapp.WhatsApp"));
        assert_eq!(icon_app("Microsoft Teams"), Some("com.microsoft.teams"));
        assert_eq!(icon_app(PHONE_CALL), Some("com.apple.mobilephone"));
        assert_eq!(icon_app("Google Meet"), None);
    }

    #[test]
    fn a_release_ends_the_call_once_it_holds() {
        let mut debounce = CallEndDebounce::default();
        assert!(!debounce.observe(false, 10.0));
        assert!(!debounce.observe(false, 11.0));
        assert!(!debounce.observe(true, 11.2), "taken back");
        assert!(!debounce.observe(false, 12.0));
        assert!(debounce.observe(false, 13.5));
    }
}

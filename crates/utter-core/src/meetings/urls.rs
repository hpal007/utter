//! Recognizes meeting rooms: whether a browser shows one, from its address or window title,
//! and the call link in a calendar event's text.

use crate::providers::{Url, percent_decoded};
use crate::unicode_text::case_insensitive_equal;
use unicode_segmentation::UnicodeSegmentation;

/// A meeting room a browser shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingMatch {
    /// What to call the meeting: the service, not the browser.
    pub service: &'static str,
    /// The room, so two tabs on the same service are told apart.
    pub room: String,
}

const TEAMS_HOSTS: [&str; 3] = [
    "teams.microsoft.com",
    "teams.live.com",
    "teams.cloud.microsoft",
];

fn found(service: &'static str, room: &str) -> Option<MeetingMatch> {
    Some(MeetingMatch {
        service,
        room: room.to_owned(),
    })
}

/// `text` split on `separator`, empty pieces left out.
fn pieces(text: &str, separator: char) -> Vec<&str> {
    text.split(separator).filter(|p| !p.is_empty()).collect()
}

/// The meeting room at the address `raw`; only a room, never a service's other pages.
pub fn meeting(raw: &str) -> Option<MeetingMatch> {
    let url = Url::parse(raw)?;
    let scheme = url.scheme?.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let host = url.host?.to_lowercase();
    let decoded = percent_decoded(&url.path)?;
    let path = pieces(&decoded, '/');
    // A Teams room in the path, or in the web client's fragment:
    // `/v2/?meetingjoin=true#/l/meetup-join/…`.
    if TEAMS_HOSTS.contains(&host.as_str()) {
        if let Some(room) = teams_room(&path) {
            return found("Microsoft Teams", room);
        }
        if !(path.is_empty() || path == ["v2"] || path == ["_"]) {
            return None;
        }
        let fragment = percent_decoded(url.fragment.as_deref()?)?;
        let route = fragment.splitn(2, '?').find(|p| !p.is_empty())?;
        return teams_room(&pieces(route, '/')).and_then(|room| found("Microsoft Teams", room));
    }
    let first = *path.first()?;
    // meet.google.com/abc-defg-hij, and the /lookup/ alias for named rooms.
    if host == "meet.google.com" {
        if first == "lookup" && path.len() >= 2 {
            return found("Google Meet", path[1]);
        }
        return is_meet_code(first)
            .then(|| found("Google Meet", first))
            .flatten();
    }
    // zoom.us/j/<id>, /wc/<id>, /s/<id>, and the personal room /my/<name>.
    if host == "zoom.us" || host.ends_with(".zoom.us") {
        if !["j", "wc", "s", "my"].contains(&first) || path.len() < 2 {
            return None;
        }
        // /wc/join/<id> puts the room one further along.
        let room = if first == "wc" && path[1] == "join" && path.len() >= 3 {
            path[2]
        } else {
            path[1]
        };
        return found("Zoom", room);
    }
    if host.ends_with(".webex.com") {
        if !["meet", "join", "wbxmjs", "m"].contains(&first) || path.len() < 2 {
            return None;
        }
        return found("Webex", path[1]);
    }
    if host == "meet.jit.si" {
        return found("Jitsi Meet", first);
    }
    None
}

/// The room in a Teams route: `l/meetup-join/<room>/…`, `meet/<room>`, or the web client's
/// `pre-join-calling/19:meeting_…`.
fn teams_room<'a>(route: &[&'a str]) -> Option<&'a str> {
    if route.len() < 2 {
        return None;
    }
    match route[0] {
        "l" if route[1].starts_with("meetup-join") => {
            Some(if route.len() >= 3 { route[2] } else { route[1] })
        }
        "meet" => Some(route[1]),
        "pre-join-calling" if route[1].starts_with("19:meeting_") => Some(route[1]),
        _ => None,
    }
}

/// The meeting a browser window shows: by its address when it has one, else by its title.
pub fn meeting_in_window(address: Option<&str>, title: Option<&str>) -> Option<MeetingMatch> {
    match address {
        Some(address) => meeting(address),
        None => meeting_in_title(title?),
    }
}

/// What ends an address written in text: a space, or a bracket or quote around it.
const LINK_END: &str = "<>\"'()[]{}|`“”‘’«»";
/// What ends a sentence after an address and is not part of it.
const LINK_TRAIL: &str = ".,;:!?";

/// The first meeting room linked in `texts` (a calendar event's URL, location and notes, in
/// that order): the address as written, and the room.
pub fn meeting_link<'a>(
    texts: impl IntoIterator<Item = &'a str>,
) -> Option<(String, MeetingMatch)> {
    texts.into_iter().find_map(|text| {
        links(text).find_map(|link| meeting(link).map(|room| (link.to_owned(), room)))
    })
}

/// The `http` and `https` addresses written in `text`.
fn links(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || LINK_END.contains(c))
        .filter_map(|word| {
            let start = word.find("https://").or_else(|| word.find("http://"))?;
            Some(word[start..].trim_end_matches(|c| LINK_TRAIL.contains(c)))
        })
}

/// Brackets and quotes taken off a title's words before a room code is looked for.
const TITLE_PUNCTUATION: &str = "()[]{}|,.\"'“”‘’«»";

/// The meeting a browser window's title names: a Google Meet room code in a title that also
/// says Meet.
pub fn meeting_in_title(title: &str) -> Option<MeetingMatch> {
    let tokens: Vec<&str> = title
        .split([' ', '\t', '\u{A0}'])
        .filter(|t| !t.is_empty())
        .map(|t| t.trim_matches(|c| TITLE_PUNCTUATION.contains(c)))
        .collect();
    if !tokens.iter().any(|t| case_insensitive_equal(t, "meet")) {
        return None;
    }
    let code = tokens.into_iter().find(|t| is_meet_code(t))?;
    found("Google Meet", code)
}

/// Whether `candidate` is a Meet code: three, four and three lowercase letters, hyphenated.
fn is_meet_code(candidate: &str) -> bool {
    let groups: Vec<&str> = candidate.split('-').collect();
    groups.len() == 3
        && groups.iter().zip([3, 4, 3]).all(|(group, length)| {
            let letters: Vec<&str> = group.graphemes(true).collect();
            letters.len() == length
                && letters.iter().all(|l| {
                    l.chars()
                        .next()
                        .is_some_and(|c| c.is_lowercase() && c.is_alphabetic())
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_calendar_event_s_call_link_is_found_in_its_text() {
        let link =
            |texts: &[&str]| meeting_link(texts.iter().copied()).map(|(l, m)| (l, m.service));
        // Google's notes, the address after a colon and ending a sentence.
        assert_eq!(
            link(&[
                "",
                "Join with Google Meet: https://meet.google.com/abc-defg-hij."
            ]),
            Some((
                "https://meet.google.com/abc-defg-hij".to_owned(),
                "Google Meet"
            ))
        );
        // Teams' invitation wraps it in angle brackets; a page that is no room is passed over.
        assert_eq!(
            link(&[
                "https://example.com/agenda",
                "Join: <https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0>",
            ]),
            Some((
                "https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0".to_owned(),
                "Microsoft Teams"
            ))
        );
        // The location before the notes; a query kept.
        assert_eq!(
            link(&[
                "https://us02web.zoom.us/j/81234567890?pwd=x",
                "https://meet.google.com/abc-defg-hij",
            ]),
            Some((
                "https://us02web.zoom.us/j/81234567890?pwd=x".to_owned(),
                "Zoom"
            ))
        );
        assert_eq!(link(&["Room 4", "no link here"]), None);
    }

    fn room(url: &str) -> Option<(&'static str, String)> {
        meeting(url).map(|m| (m.service, m.room))
    }

    fn expect(url: &str, service: &'static str, expected: &str) {
        assert_eq!(room(url), Some((service, expected.to_owned())), "{url}");
    }

    #[test]
    fn rooms_and_non_rooms() {
        expect(
            "https://meet.google.com/abc-defg-hij",
            "Google Meet",
            "abc-defg-hij",
        );
        expect(
            "https://meet.google.com/abc-defg-hij?hs=122",
            "Google Meet",
            "abc-defg-hij",
        );
        expect(
            "https://meet.google.com/lookup/standup",
            "Google Meet",
            "standup",
        );
        expect(
            "https://us02web.zoom.us/j/81234567890",
            "Zoom",
            "81234567890",
        );
        expect("https://zoom.us/wc/join/81234567890", "Zoom", "81234567890");
        expect("https://example.zoom.us/my/alex", "Zoom", "alex");
        expect(
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0",
            "Microsoft Teams",
            "19:meeting_abc",
        );
        expect(
            "https://teams.live.com/meet/9312345678",
            "Microsoft Teams",
            "9312345678",
        );
        expect("https://example.webex.com/meet/alex", "Webex", "alex");
        expect(
            "https://teams.microsoft.com/v2/?meetingjoin=true#/l/meetup-join/19:meeting_abc@thread.v2/0?context=%7B%7D&anon=true",
            "Microsoft Teams",
            "19:meeting_abc@thread.v2",
        );
        expect(
            "https://teams.microsoft.com/_#/l/meetup-join/19%3ameeting_abc%40thread.v2/0",
            "Microsoft Teams",
            "19:meeting_abc@thread.v2",
        );
        expect(
            "https://teams.microsoft.com/_#/pre-join-calling/19:meeting_abc@thread.v2",
            "Microsoft Teams",
            "19:meeting_abc@thread.v2",
        );
        expect(
            "https://teams.live.com/v2/?meetingjoin=true#/meet/9312345678?p=xyz",
            "Microsoft Teams",
            "9312345678",
        );
        expect(
            "https://teams.cloud.microsoft/v2/?meetingjoin=true#/l/meetup-join/19:meeting_def@thread.v2/0",
            "Microsoft Teams",
            "19:meeting_def@thread.v2",
        );
        expect(
            "https://meet.jit.si/UtterStandup",
            "Jitsi Meet",
            "UtterStandup",
        );
        for url in [
            "https://meet.google.com/",
            "https://meet.google.com/landing",
            "https://meet.google.com/_meet/settings",
            "https://meet.google.com/abc-def-hij",
            "https://meet.google.com/ABC-DEFG-HIJ",
            "https://meet.google.com/abc-de1g-hij",
            "https://zoom.us/",
            "https://zoom.us/pricing",
            "https://notzoom.us/j/81234567890",
            "https://teams.microsoft.com/v2/",
            "https://www.webex.com/",
            "https://teams.microsoft.com/v2/#/conversations/19:abc@thread.v2",
            "https://teams.microsoft.com/v2/#/calendarv2",
            "https://teams.microsoft.com/_#/pre-join-calling/19:abc@thread.skype",
            "https://teams.microsoft.com/v2/?meetingjoin=true",
            "https://teams.microsoft.com/settings#/l/meetup-join/19:meeting_abc@thread.v2/0",
            "https://meet.jit.si/",
            "https://mail.google.com/mail/u/0/#inbox",
            "https://github.com/anthropics/claude-code",
            "chrome://newtab/",
            "",
            "file:///Users/x/meet.google.com/abc-defg-hij",
        ] {
            assert_eq!(room(url), None, "{url} should not be a meeting");
        }
    }

    #[test]
    fn meet_codes_in_window_titles() {
        assert_eq!(
            meeting_in_title("Meet - ojy-fbsv-gqp"),
            found("Google Meet", "ojy-fbsv-gqp")
        );
        assert!(meeting_in_title("Meet \u{2013} abc-defg-hij").is_some());
        assert!(meeting_in_title("Meet (abc-defg-hij)").is_some());
        // Windows browsers' window titles: the front tab's title and the browser's name.
        for title in [
            "Meet - abc-defg-hij - Google Chrome",
            "Meet - abc-defg-hij and 2 more pages - Work - Microsoft\u{200B} Edge",
            "Meet - abc-defg-hij \u{2014} Mozilla Firefox",
        ] {
            assert_eq!(
                meeting_in_title(title),
                found("Google Meet", "abc-defg-hij"),
                "{title}"
            );
        }
        for title in [
            "fix-auth-bug \u{2014} utter \u{2014} nvim",
            "one-time-use tokens \u{00B7} Auth0 Docs",
            "the-best-way to write Swift",
            "Draft: pre-work-doc - Google Docs",
            "Call (abc-defg-hij)",
            "get-user-api",
            "Google Meet",
            "Meet",
            "",
            "Zoom",
            "Microsoft Teams",
            "Meeting notes - Obsidian",
            "meet.google.com",
            "Meet - ABC-DEFG-HIJ",
            "Meet - abc-def-hij",
            "Meet - ab1-defg-hij",
        ] {
            assert_eq!(
                meeting_in_title(title),
                None,
                "{title} should not be a meeting"
            );
        }
    }
}

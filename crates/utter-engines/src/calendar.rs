//! The network half of the Windows calendar: signing in to Google Calendar or Outlook through
//! the system browser and a loopback redirect on 127.0.0.1 with PKCE, trading a code or a
//! refresh token at the token endpoint, and reading the next events. What the answers mean is
//! `utter_core::calendar`; this file only sends and receives.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use reqwest::Url;
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use utter_core::calendar::oauth::{self, Granted, Provider, Refused, base64url};
use utter_core::calendar::{Event, google, graph};

/// How long a request to Google or Microsoft may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The most pages read of one list, so a calendar with a runaway series cannot keep a read going.
const MAX_PAGES: usize = 5;

/// The client for every calendar request.
pub fn client() -> Client {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(REQUEST_TIMEOUT)
        .build()
        .expect("the HTTP client for calendars could not be built (TLS or resolver)")
}

/// The app's registration with a provider, from the build (never in the repository).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientId {
    pub id: String,
    /// Google's secret for a Desktop app client, which Google says is not kept secret by an
    /// installed app and is sent when the build has one; Microsoft's public clients have none.
    pub secret: Option<String>,
}

/// PKCE's S256 challenge for `verifier` (RFC 7636 §4.2).
pub fn challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// The sign-in page's address for `provider`.
pub fn authorize_url(
    provider: Provider,
    client: &ClientId,
    redirect: &str,
    challenge: &str,
    state: &str,
) -> String {
    let mut url = Url::parse(provider.authorize_endpoint()).expect("a fixed address");
    url.query_pairs_mut()
        .append_pair("client_id", &client.id)
        .append_pair("redirect_uri", redirect)
        .append_pair("response_type", "code")
        .append_pair("scope", provider.scopes())
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .extend_pairs(provider.extra_authorize_parameters());
    url.into()
}

/// Why waiting for the browser to come back ended without a code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInError {
    /// The provider refused, or the person said no.
    Refused(Refused),
    /// Nothing came back in time.
    TimedOut,
    /// Disconnect was pressed while it waited.
    Cancelled,
    /// The listener or the network failed.
    Failed(String),
}

impl SignInError {
    pub fn sentence(&self) -> String {
        match self {
            SignInError::Refused(refused) => refused.sentence(),
            SignInError::TimedOut => "Nothing came back from the browser: connect again.".into(),
            SignInError::Cancelled => "Sign-in was cancelled.".into(),
            SignInError::Failed(why) => format!("Sign-in failed: {why}"),
        }
    }
}

/// The loopback listener the browser is sent back to.
#[derive(Debug)]
pub struct Loopback {
    listener: TcpListener,
    pub redirect: String,
}

impl Loopback {
    /// Listens on a free port of 127.0.0.1 only, so no other computer can reach it; the
    /// redirect names it as `provider`'s [`Provider::redirect_host`].
    pub fn bind(provider: Provider) -> Result<Self, SignInError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .map_err(|e| SignInError::Failed(e.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|e| SignInError::Failed(e.to_string()))?
            .port();
        Ok(Self {
            listener,
            redirect: format!("http://{}:{port}", provider.redirect_host()),
        })
    }

    /// The code the browser brings back with `state`, waiting until `limit` or `cancelled`. A
    /// request without the right `state` (a favicon, another page) is answered and ignored.
    pub fn wait(
        &self,
        state: &str,
        limit: Duration,
        cancelled: &AtomicBool,
    ) -> Result<String, SignInError> {
        let started = Instant::now();
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err(SignInError::Cancelled);
            }
            if started.elapsed() > limit {
                return Err(SignInError::TimedOut);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = answer(stream, state) {
                        return result;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(e) => return Err(SignInError::Failed(e.to_string())),
            }
        }
    }
}

/// Reads one request from the browser and answers it with a page saying what happened; `None`
/// for one that is not the sign-in's reply.
fn answer(stream: TcpStream, state: &str) -> Option<Result<String, SignInError>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).ok()?;
    let target = line.split_whitespace().nth(1)?;
    let result = redirect_result(target, state);
    let page = match &result {
        None => {
            let _ = respond(stream, "404 Not Found", "Not found.");
            return None;
        }
        Some(Ok(_)) => "Utter is connected to your calendar. You can close this tab.".to_owned(),
        Some(Err(error)) => format!("{} You can close this tab.", error.sentence()),
    };
    let _ = respond(stream, "200 OK", &page);
    result
}

/// What the redirect's request target (`/?code=…&state=…`) says, for the sign-in with `state`.
fn redirect_result(target: &str, state: &str) -> Option<Result<String, SignInError>> {
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    let mut code = None;
    let mut error = None;
    let mut description = None;
    let mut matched = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "error_description" => description = Some(value.into_owned()),
            "state" => matched = value == state,
            _ => {}
        }
    }
    if !matched {
        return None;
    }
    if let Some(error) = error {
        return Some(Err(SignInError::Refused(oauth::refusal(
            &error,
            description.as_deref(),
        ))));
    }
    code.map(Ok)
}

fn respond(mut stream: TcpStream, status: &str, text: &str) -> std::io::Result<()> {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Utter</title>\
         <p style=\"font:15px system-ui,sans-serif;margin:40px\">{text}</p>"
    );
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

/// `pairs` as an `application/x-www-form-urlencoded` body.
fn form(pairs: &[(&str, &str)]) -> String {
    let mut url = Url::parse("http://form.invalid/").expect("a fixed address");
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap_or_default().to_owned()
}

/// Trades the browser's `code` for tokens.
pub fn exchange(
    http: &Client,
    provider: Provider,
    client: &ClientId,
    code: &str,
    verifier: &str,
    redirect: &str,
    now_ms: i64,
) -> Result<Granted, Refused> {
    let mut pairs = vec![
        ("client_id", client.id.as_str()),
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect),
    ];
    if provider == Provider::Microsoft {
        pairs.push(("scope", provider.scopes()));
    }
    if let Some(secret) = client.secret.as_deref() {
        pairs.push(("client_secret", secret));
    }
    token_call(http, provider, &pairs, now_ms)
}

/// A new access token from `refresh_token`.
pub fn refresh(
    http: &Client,
    provider: Provider,
    client: &ClientId,
    refresh_token: &str,
    now_ms: i64,
) -> Result<Granted, Refused> {
    let mut pairs = vec![
        ("client_id", client.id.as_str()),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    if provider == Provider::Microsoft {
        pairs.push(("scope", provider.scopes()));
    }
    if let Some(secret) = client.secret.as_deref() {
        pairs.push(("client_secret", secret));
    }
    token_call(http, provider, &pairs, now_ms)
}

fn token_call(
    http: &Client,
    provider: Provider,
    pairs: &[(&str, &str)],
    now_ms: i64,
) -> Result<Granted, Refused> {
    let response = http
        .post(provider.token_endpoint())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form(pairs))
        .send()
        .map_err(|e| Refused::Other(plain_error(e)))?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .map_err(|e| Refused::Other(plain_error(e)))?;
    oauth::token_reply(status, &body, now_ms)
}

/// Why reading the events failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// HTTP 401: the access token was refused, so a fresh one is needed.
    Unauthorized,
    Failed(String),
}

/// The events of every calendar Google Calendar shows, overlapping `from_ms` to `to_ms`.
pub fn google_events(
    http: &Client,
    token: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<Event>, FetchError> {
    let list = get(
        http,
        token,
        "https://www.googleapis.com/calendar/v3/users/me/calendarList?minAccessRole=reader",
        &[],
    )?;
    let calendars = google::calendars(&list).map_err(|e| FetchError::Failed(e.to_string()))?;
    let (from, to) = (rfc3339(from_ms), rfc3339(to_ms));
    let mut events = Vec::new();
    for calendar in calendars {
        let mut base = Url::parse("https://www.googleapis.com/calendar/v3/calendars/")
            .expect("a fixed address");
        base.path_segments_mut()
            .map_err(|()| FetchError::Failed("no path".into()))?
            .pop_if_empty()
            .push(&calendar.id)
            .push("events");
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut url = base.clone();
            url.query_pairs_mut()
                .append_pair("timeMin", &from)
                .append_pair("timeMax", &to)
                .append_pair("singleEvents", "true")
                .append_pair("orderBy", "startTime")
                .append_pair("maxResults", "250");
            if let Some(next) = &page_token {
                url.query_pairs_mut().append_pair("pageToken", next);
            }
            let body = get(http, token, url.as_str(), &[])?;
            let page = google::events(&body, &calendar.name)
                .map_err(|e| FetchError::Failed(e.to_string()))?;
            events.extend(page.events);
            match page.next {
                Some(next) => page_token = Some(next),
                None => break,
            }
        }
    }
    Ok(events)
}

/// The events of every Outlook calendar, overlapping `from_ms` to `to_ms`. `me` is the
/// signed-in address, left out of those invited.
pub fn graph_events(
    http: &Client,
    token: &str,
    from_ms: i64,
    to_ms: i64,
    me: Option<&str>,
) -> Result<Vec<Event>, FetchError> {
    let mut calendars = Vec::new();
    let mut next = Some("https://graph.microsoft.com/v1.0/me/calendars?$select=id,name".to_owned());
    for _ in 0..MAX_PAGES {
        let Some(url) = next.take() else { break };
        let page = graph::calendars(&get(http, token, &url, &[])?)
            .map_err(|e| FetchError::Failed(e.to_string()))?;
        calendars.extend(page.items);
        next = page.next;
    }
    let prefer = [(
        "Prefer",
        "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"",
    )];
    let (from, to) = (rfc3339(from_ms), rfc3339(to_ms));
    let mut events = Vec::new();
    for calendar in calendars {
        let mut url =
            Url::parse("https://graph.microsoft.com/v1.0/me/calendars/").expect("a fixed address");
        url.path_segments_mut()
            .map_err(|()| FetchError::Failed("no path".into()))?
            .pop_if_empty()
            .push(&calendar.id)
            .push("calendarView");
        url.query_pairs_mut()
            .append_pair("startDateTime", &from)
            .append_pair("endDateTime", &to)
            .append_pair("$select", graph::EVENT_FIELDS)
            .append_pair("$top", "100");
        let mut next = Some(url.to_string());
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take() else { break };
            let page = graph::events(&get(http, token, &url, &prefer)?, &calendar.name, me)
                .map_err(|e| FetchError::Failed(e.to_string()))?;
            events.extend(page.items);
            next = page.next;
        }
    }
    Ok(events)
}

fn get(
    http: &Client,
    token: &str,
    url: &str,
    headers: &[(&str, &str)],
) -> Result<String, FetchError> {
    let mut request = http.get(url).bearer_auth(token);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request
        .send()
        .map_err(|e| FetchError::Failed(plain_error(e)))?;
    let status = response.status();
    if status.as_u16() == 401 {
        return Err(FetchError::Unauthorized);
    }
    let body = response
        .text()
        .map_err(|e| FetchError::Failed(plain_error(e)))?;
    if !status.is_success() {
        return Err(FetchError::Failed(format!("HTTP {}", status.as_u16())));
    }
    Ok(body)
}

/// A request's failure without the address, which carries the query.
fn plain_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        return "it timed out".into();
    }
    if error.is_connect() {
        return "it could not connect".into();
    }
    error.without_url().to_string()
}

fn rfc3339(ms: i64) -> String {
    utter_core::time::iso8601(ms.div_euclid(1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_rfc_7636s() {
        // RFC 7636, Appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn the_sign_in_address_carries_pkce_and_the_scopes() {
        let client = ClientId {
            id: "abc.apps.googleusercontent.com".into(),
            secret: None,
        };
        let url = authorize_url(
            Provider::Google,
            &client,
            "http://127.0.0.1:5000",
            "chal",
            "st",
        );
        let parsed = Url::parse(&url).expect("an address");
        let pairs: std::collections::HashMap<String, String> =
            parsed.query_pairs().into_owned().collect();
        assert_eq!(pairs["redirect_uri"], "http://127.0.0.1:5000");
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["prompt"], "consent");
        assert!(pairs["scope"].contains("calendar.events.readonly"));
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    }

    #[test]
    fn the_redirect_gives_the_code_only_for_its_own_state() {
        assert_eq!(
            redirect_result("/?code=4%2F0Ab&state=xyz&scope=a", "xyz"),
            Some(Ok("4/0Ab".to_owned()))
        );
        assert_eq!(redirect_result("/?code=4%2F0Ab&state=other", "xyz"), None);
        assert_eq!(redirect_result("/favicon.ico", "xyz"), None);
        assert_eq!(
            redirect_result(
                "/?error=access_denied&error_description=AADSTS65004%3A+User+declined&state=xyz",
                "xyz"
            ),
            Some(Err(SignInError::Refused(Refused::Declined)))
        );
    }

    #[test]
    fn a_form_body_is_encoded() {
        assert_eq!(
            form(&[("code", "4/0A b"), ("scope", "openid Calendars.Read")]),
            "code=4%2F0A+b&scope=openid+Calendars.Read"
        );
    }

    #[test]
    fn the_loopback_answers_the_browser_and_gives_the_code() {
        let loopback = Loopback::bind(Provider::Google).expect("a port");
        let address = loopback.redirect.trim_start_matches("http://").to_owned();
        let microsoft = Loopback::bind(Provider::Microsoft).expect("a port");
        assert!(microsoft.redirect.starts_with("http://localhost:"));
        let browser = std::thread::spawn(move || {
            use std::io::Read;
            let mut stream = TcpStream::connect(address).expect("connects");
            stream
                .write_all(b"GET /?state=s1&code=abc HTTP/1.1\r\nHost: x\r\n\r\n")
                .expect("sends");
            let mut page = String::new();
            stream.read_to_string(&mut page).expect("reads");
            page
        });
        let cancelled = AtomicBool::new(false);
        let code = loopback.wait("s1", Duration::from_secs(5), &cancelled);
        assert_eq!(code, Ok("abc".to_owned()));
        assert!(
            browser
                .join()
                .expect("joins")
                .contains("You can close this tab")
        );
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(
            loopback.wait("s1", Duration::from_secs(5), &cancelled),
            Err(SignInError::Cancelled)
        );
    }
}

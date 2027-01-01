//! The calendar on Windows: Google Calendar and Outlook, each signed in to in the browser
//! (`calendar.connect`), read and merged into the events `calendar.rs` turns into
//! `calendar.next`. Each refresh token is kept in Windows Credential Manager through
//! `utter_platform::secrets`, never in settings, logs or files; access tokens live in memory.
//! The events are read again at most every [`CACHE_FOR`], so the menu, the window and
//! `utter mcp` asking often cost one read.
//!
//! The app's client IDs come from the build: `UTTER_GOOGLE_CLIENT_ID` (with
//! `UTTER_GOOGLE_CLIENT_SECRET`, Google's Desktop-app secret, when it has one) and
//! `UTTER_MICROSOFT_CLIENT_ID`, read by `option_env!` when the app is compiled. A build without one
//! offers no sign-in for that provider.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use utter_common::protocol::{CalendarAccount, CalendarAccountState};
use utter_core::calendar::oauth::{Granted, Provider, Refused, base64url};
use utter_core::calendar::{self, Event};
use utter_engines::calendar::{self as fetch, ClientId, FetchError, Loopback, SignInError};
use utter_platform::{browser, random, secrets};

/// How long events read are used before they are read again.
const CACHE_FOR: Duration = Duration::from_secs(90);
/// How long a sign-in waits for the browser to come back.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(300);
/// How far back and ahead each read reaches, covering every window `calendar.rs` asks for.
const BEHIND_MS: i64 = 12 * 3_600_000;
const AHEAD_MS: i64 = 7 * 24 * 3_600_000 + 3_600_000;

/// The provider's client ID from the build, when it has one.
fn client_id(provider: Provider) -> Option<ClientId> {
    fn read(value: Option<&'static str>) -> Option<String> {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    }
    match provider {
        Provider::Google => Some(ClientId {
            id: read(option_env!("UTTER_GOOGLE_CLIENT_ID"))?,
            secret: read(option_env!("UTTER_GOOGLE_CLIENT_SECRET")),
        }),
        Provider::Microsoft => Some(ClientId {
            id: read(option_env!("UTTER_MICROSOFT_CLIENT_ID"))?,
            secret: None,
        }),
    }
}

/// The Credential Manager entry a provider's refresh token is kept under.
fn kept_under(provider: Provider) -> String {
    format!("calendar.{}", provider.key())
}

/// One provider's sign-in as this run of the app knows it.
#[derive(Debug, Default)]
struct Session {
    /// The access token and the address signed in with, from the last refresh.
    granted: Option<Granted>,
    /// The provider refused the kept refresh token.
    expired: bool,
    /// The provider's events from its last good read.
    events: Vec<Event>,
    /// When the provider last could not be reached, and why: not asked again for [`CACHE_FOR`],
    /// as each try may wait its whole time limit.
    unreached: Option<(Instant, String)>,
}

#[derive(Debug, Default)]
struct State {
    sessions: HashMap<Provider, Session>,
    /// When the events were last read, and the span read.
    read: Option<(Instant, i64, i64)>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
/// Each account's events from its last good read, for [`known_events`]: apart from [`STATE`],
/// which is held while the network answers.
static KNOWN: LazyLock<Mutex<Vec<Vec<Event>>>> = LazyLock::new(Mutex::default);
/// The sign-in waiting for the browser for each provider: setting the flag stops it.
static WAITING: LazyLock<Mutex<HashMap<Provider, Arc<AtomicBool>>>> = LazyLock::new(Mutex::default);
static HTTP: LazyLock<reqwest::blocking::Client> = LazyLock::new(fetch::client);

fn state() -> MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Every provider's account as Settings lists it, trying a kept sign-in once an hour so an
/// expired one shows as such.
pub fn accounts() -> Vec<CalendarAccount> {
    let mut state = state();
    let now_ms = crate::history::now_ms();
    Provider::ALL
        .into_iter()
        .map(|provider| {
            let _ = access_token(&mut state, provider, now_ms);
            account(&state, provider)
        })
        .collect()
}

fn account(state: &State, provider: Provider) -> CalendarAccount {
    let kept = || matches!(secrets::load_long(&kept_under(provider)), Ok(Some(_)));
    let session = state.sessions.get(&provider);
    let state = if client_id(provider).is_none() {
        CalendarAccountState::NotSetUp
    } else if session.is_some_and(|s| s.expired) {
        CalendarAccountState::Expired
    } else if kept() {
        CalendarAccountState::Connected
    } else {
        CalendarAccountState::NotConnected
    };
    CalendarAccount {
        provider: provider.key().to_owned(),
        name: provider.name().to_owned(),
        state,
    }
}

/// A good access token for `provider`: the one held, or a new one from the kept refresh token.
/// `Ok(None)` when not signed in or the sign-in expired; `Err` when the provider could not be
/// reached, which leaves the sign-in as it was.
fn access_token(
    state: &mut State,
    provider: Provider,
    now_ms: i64,
) -> Result<Option<Granted>, String> {
    let Some(client) = client_id(provider) else {
        return Ok(None);
    };
    let session = state.sessions.entry(provider).or_default();
    if let Some(granted) = session.granted.as_ref().filter(|g| g.fresh(now_ms)) {
        return Ok(Some(granted.clone()));
    }
    let Some(refresh_token) =
        secrets::load_long(&kept_under(provider)).map_err(|e| e.to_string())?
    else {
        *session = Session::default();
        return Ok(None);
    };
    if session.expired {
        return Ok(None);
    }
    if let Some((at, why)) = &session.unreached
        && at.elapsed() < CACHE_FOR
    {
        return Err(why.clone());
    }
    match fetch::refresh(&HTTP, provider, &client, &refresh_token, now_ms) {
        Ok(mut granted) => {
            if let Some(new) = granted.refresh_token.take()
                && let Err(error) = secrets::save_long(&kept_under(provider), &new)
            {
                tracing::warn!(provider = provider.key(), %error, "the new calendar sign-in was not kept");
            }
            // A refresh may come without an ID token; the address stays the one known.
            if granted.account.is_none() {
                granted.account = session.granted.as_ref().and_then(|g| g.account.clone());
            }
            session.unreached = None;
            session.granted = Some(granted.clone());
            Ok(Some(granted))
        }
        Err(Refused::SignInExpired) => {
            tracing::info!(provider = provider.key(), "the calendar sign-in expired");
            session.granted = None;
            session.expired = true;
            session.events.clear();
            Ok(None)
        }
        Err(refused) => {
            let why = refused.sentence();
            session.unreached = Some((Instant::now(), why.clone()));
            Err(why)
        }
    }
}

/// The events of every connected account overlapping `from_ms` to `to_ms`, soonest first.
/// Read again once [`CACHE_FOR`] has passed; an account that cannot be reached keeps its last
/// events until it can.
pub fn events(from_ms: i64, to_ms: i64) -> Vec<Event> {
    let mut state = state();
    let now_ms = crate::history::now_ms();
    let fresh = state.read.is_some_and(|(at, read_from, read_to)| {
        at.elapsed() < CACHE_FOR && read_from <= from_ms && to_ms <= read_to
    });
    if !fresh {
        let (read_from, read_to) = (
            from_ms.min(now_ms - BEHIND_MS),
            to_ms.max(now_ms + AHEAD_MS),
        );
        for provider in Provider::ALL {
            read(&mut state, provider, read_from, read_to, now_ms);
        }
        state.read = Some((Instant::now(), read_from, read_to));
        keep_known(&state);
    }
    drop(state);
    known_events(from_ms, to_ms)
}

/// The events of the last read overlapping `from_ms` to `to_ms`, soonest first, without waiting
/// for one under way.
pub fn known_events(from_ms: i64, to_ms: i64) -> Vec<Event> {
    let accounts = known()
        .iter()
        .map(|events| {
            events
                .iter()
                .filter(|event| calendar::overlaps(event, from_ms, to_ms))
                .cloned()
                .collect()
        })
        .collect();
    calendar::merge(accounts)
}

/// Keeps what `state` has read for [`known_events`].
fn keep_known(state: &State) {
    *known() = Provider::ALL
        .into_iter()
        .filter_map(|provider| state.sessions.get(&provider))
        .map(|session| session.events.clone())
        .collect();
}

fn known() -> MutexGuard<'static, Vec<Vec<Event>>> {
    KNOWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Reads `provider`'s events into its session, asking for a new access token once if the one
/// held is refused.
fn read(state: &mut State, provider: Provider, from_ms: i64, to_ms: i64, now_ms: i64) {
    for attempt in 0..2 {
        let granted = match access_token(state, provider, now_ms) {
            Ok(Some(granted)) => granted,
            Ok(None) => {
                if let Some(session) = state.sessions.get_mut(&provider) {
                    session.events.clear();
                }
                return;
            }
            Err(why) => {
                tracing::warn!(provider = provider.key(), %why, "the calendar was not read");
                return;
            }
        };
        let read = match provider {
            Provider::Google => fetch::google_events(&HTTP, &granted.access_token, from_ms, to_ms),
            Provider::Microsoft => fetch::graph_events(
                &HTTP,
                &granted.access_token,
                from_ms,
                to_ms,
                granted.account.as_deref(),
            ),
        };
        let session = state.sessions.entry(provider).or_default();
        match read {
            Ok(events) => {
                session.events = events;
                return;
            }
            Err(FetchError::Unauthorized) if attempt == 0 => session.granted = None,
            Err(FetchError::Unauthorized) => {
                tracing::warn!(
                    provider = provider.key(),
                    "the calendar refused a new token"
                );
                return;
            }
            Err(FetchError::Failed(why)) => {
                tracing::warn!(provider = provider.key(), %why, "the calendar was not read");
                return;
            }
        }
    }
}

/// Signs in to `provider` in the browser and keeps the sign-in; waits up to [`SIGN_IN_LIMIT`]
/// for the browser to come back, or until `calendar.disconnect` stops it.
pub fn connect(provider_key: &str) -> Result<CalendarAccount, String> {
    let provider = provider(provider_key)?;
    let client = client_id(provider).ok_or_else(|| {
        format!(
            "This build of Utter has no {} client ID, so it cannot sign in.",
            provider.name()
        )
    })?;
    let draw = |count| random::bytes(count).ok_or("Windows gave no random bytes.");
    let verifier = base64url(&draw(32)?);
    let sign_in_state = base64url(&draw(16)?);
    let loopback = Loopback::bind(provider).map_err(|e| e.sentence())?;
    let url = fetch::authorize_url(
        provider,
        &client,
        &loopback.redirect,
        &fetch::challenge(&verifier),
        &sign_in_state,
    );
    let cancelled = Arc::new(AtomicBool::new(false));
    // A second Connect replaces the sign-in still waiting.
    if let Some(older) = waiting().insert(provider, cancelled.clone()) {
        older.store(true, Ordering::Relaxed);
    }
    let result = browser::open(&url)
        .map_err(|why| format!("The browser did not open: {why}"))
        .and_then(|()| {
            loopback
                .wait(&sign_in_state, SIGN_IN_LIMIT, &cancelled)
                .map_err(|e| e.sentence())
        })
        .and_then(|code| {
            let now_ms = crate::history::now_ms();
            fetch::exchange(
                &HTTP,
                provider,
                &client,
                &code,
                &verifier,
                &loopback.redirect,
                now_ms,
            )
            .map_err(|refused| SignInError::Refused(refused).sentence())
        });
    {
        let mut waiting = waiting();
        if waiting
            .get(&provider)
            .is_some_and(|flag| Arc::ptr_eq(flag, &cancelled))
        {
            waiting.remove(&provider);
        }
    }
    let mut granted = result?;
    let refresh_token = granted
        .refresh_token
        .take()
        .ok_or("The sign-in gave no refresh token, so Utter could not stay connected.")?;
    secrets::save_long(&kept_under(provider), &refresh_token)
        .map_err(|e| format!("The sign-in was not kept: {e}"))?;
    let mut state = state();
    state.sessions.insert(
        provider,
        Session {
            granted: Some(granted),
            ..Session::default()
        },
    );
    state.read = None;
    tracing::info!(provider = provider.key(), "a calendar was connected");
    Ok(account(&state, provider))
}

/// Forgets `provider`'s sign-in, and stops one waiting for the browser.
pub fn disconnect(provider_key: &str) -> Result<CalendarAccount, String> {
    let provider = provider(provider_key)?;
    if let Some(flag) = waiting().remove(&provider) {
        flag.store(true, Ordering::Relaxed);
    }
    secrets::delete_long(&kept_under(provider)).map_err(|e| e.to_string())?;
    let mut state = state();
    state.sessions.remove(&provider);
    state.read = None;
    keep_known(&state);
    Ok(account(&state, provider))
}

fn provider(key: &str) -> Result<Provider, String> {
    Provider::from_key(key).ok_or_else(|| format!("no calendar \"{key}\"; google or microsoft"))
}

fn waiting() -> MutexGuard<'static, HashMap<Provider, Arc<AtomicBool>>> {
    WAITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

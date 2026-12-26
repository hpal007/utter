//! Signing in to a calendar on Windows: OAuth 2.0 for installed apps (the system browser, a
//! loopback redirect on 127.0.0.1 and PKCE), asking only to read calendars. What each provider
//! takes, and every decision about the tokens it answers with, is here with no network: whether
//! an access token is still good, whether a refusal means the sign-in expired, and the address
//! the person signed in with.
//!
//! Google: <https://developers.google.com/identity/protocols/oauth2/native-app>.
//! Microsoft: <https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow>.

use serde::Deserialize;

/// A calendar account Utter can sign in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    Google,
    /// Microsoft 365 (work or school) and Outlook.com, through the `common` sign-in address.
    Microsoft,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Google, Provider::Microsoft];

    /// The name the protocol and `utter doctor` use: `google`, `microsoft`.
    pub fn key(self) -> &'static str {
        match self {
            Provider::Google => "google",
            Provider::Microsoft => "microsoft",
        }
    }

    pub fn from_key(key: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.key() == key)
    }

    /// The name Settings shows.
    pub fn name(self) -> &'static str {
        match self {
            Provider::Google => "Google Calendar",
            Provider::Microsoft => "Outlook",
        }
    }

    pub fn authorize_endpoint(self) -> &'static str {
        match self {
            Provider::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Provider::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        }
    }

    pub fn token_endpoint(self) -> &'static str {
        match self {
            Provider::Google => "https://oauth2.googleapis.com/token",
            Provider::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/token",
        }
    }

    /// The host the loopback redirect names. Google takes `127.0.0.1` with any port. Microsoft
    /// ignores the port only for `localhost` ("Redirect URI restrictions"), so it is
    /// `http://localhost` there; the listener is on 127.0.0.1 either way, which a browser
    /// reaches for `localhost` once `::1` refuses.
    pub fn redirect_host(self) -> &'static str {
        match self {
            Provider::Google => "127.0.0.1",
            Provider::Microsoft => "localhost",
        }
    }

    /// What the sign-in asks for, space-separated: reading calendars only, plus what names the
    /// account (`openid`, `email`/`profile`) and, for Microsoft, a refresh token
    /// (`offline_access`; Google always gives an installed app one).
    pub fn scopes(self) -> &'static str {
        match self {
            Provider::Google => {
                "openid email https://www.googleapis.com/auth/calendar.calendarlist.readonly \
                 https://www.googleapis.com/auth/calendar.events.readonly"
            }
            Provider::Microsoft => "openid profile offline_access Calendars.Read",
        }
    }

    /// The parameters the authorization address takes beyond the standard ones: Google's
    /// `prompt=consent` so a refresh token comes even for an account that signed in before.
    pub fn extra_authorize_parameters(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Provider::Google => &[("access_type", "offline"), ("prompt", "consent")],
            Provider::Microsoft => &[("prompt", "select_account")],
        }
    }
}

/// How early an access token is taken as expired, so a request never goes out with one that
/// runs out on the way.
pub const EXPIRY_MARGIN_MS: i64 = 60_000;

/// What a token endpoint answered with when it accepted a code or a refresh token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Granted {
    pub access_token: String,
    /// Unix milliseconds the access token runs out at.
    pub expires_at_ms: i64,
    /// A new refresh token, which replaces the one kept; Microsoft sends one with each refresh.
    pub refresh_token: Option<String>,
    /// The address signed in with, read from the ID token.
    pub account: Option<String>,
}

impl Granted {
    /// Whether the access token is still good at `now_ms`.
    pub fn fresh(&self, now_ms: i64) -> bool {
        now_ms + EXPIRY_MARGIN_MS < self.expires_at_ms
    }
}

/// Why a token endpoint, or the sign-in page through the redirect, refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The refresh token was revoked or ran out (`invalid_grant`): signing in again is the only
    /// way back.
    SignInExpired,
    /// The account's organisation lets only an admin approve apps that read calendars.
    NeedsAdmin,
    /// The person said no on the sign-in page, or closed it.
    Declined,
    /// Anything else, as the provider said it.
    Other(String),
}

impl Refused {
    /// What Settings says of it.
    pub fn sentence(&self) -> String {
        match self {
            Refused::SignInExpired => "The sign-in expired: connect again.".to_owned(),
            Refused::NeedsAdmin => "Your organisation needs an admin to approve Utter before it \
                                    can read your calendar."
                .to_owned(),
            Refused::Declined => "Sign-in was cancelled.".to_owned(),
            Refused::Other(why) => format!("Sign-in failed: {why}"),
        }
    }
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: Option<String>,
    expires_in: Option<i64>,
    refresh_token: Option<String>,
    id_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// A token endpoint's answer (`status`, `body`) read at `now_ms`.
pub fn token_reply(status: u16, body: &str, now_ms: i64) -> Result<Granted, Refused> {
    let Ok(reply) = serde_json::from_str::<TokenReply>(body) else {
        return Err(Refused::Other(format!(
            "HTTP {status}, an answer that is not JSON"
        )));
    };
    if let Some(error) = reply.error.as_deref() {
        return Err(refusal(error, reply.error_description.as_deref()));
    }
    match reply.access_token.filter(|token| !token.is_empty()) {
        Some(access_token) if (200..300).contains(&status) => Ok(Granted {
            access_token,
            // An answer without a lifetime is taken as Google's and Microsoft's usual hour.
            expires_at_ms: now_ms + reply.expires_in.unwrap_or(3600) * 1000,
            refresh_token: reply.refresh_token.filter(|token| !token.is_empty()),
            account: reply.id_token.as_deref().and_then(id_token_account),
        }),
        _ => Err(Refused::Other(format!(
            "HTTP {status} with no access token"
        ))),
    }
}

/// An OAuth error code with its description (from a token endpoint, or the redirect's
/// `error` and `error_description`) as a [`Refused`].
pub fn refusal(error: &str, description: Option<&str>) -> Refused {
    let description = description.unwrap_or("");
    // AADSTS65001: no consent; AADSTS90094 and AADSTS90095: an admin must grant it.
    let admin = ["AADSTS90094", "AADSTS90095", "AADSTS65001"];
    if admin.iter().any(|code| description.contains(code))
        || error == "consent_required"
        || error == "admin_consent_required"
    {
        return Refused::NeedsAdmin;
    }
    match error {
        "invalid_grant" => Refused::SignInExpired,
        "access_denied" => Refused::Declined,
        _ if description.is_empty() => Refused::Other(error.to_owned()),
        // Microsoft's descriptions carry a trace and a time after the first line.
        _ => Refused::Other(
            description
                .lines()
                .next()
                .unwrap_or(description)
                .trim()
                .to_owned(),
        ),
    }
}

/// The address in an ID token's claims: Microsoft's `preferred_username`, else `email`. The
/// token came straight from the token endpoint over TLS, so its signature is not checked; the
/// address only keeps the person out of their own meetings' invitees.
pub fn id_token_account(token: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Claims {
        preferred_username: Option<String>,
        email: Option<String>,
    }
    let payload = token.split('.').nth(1)?;
    let claims: Claims = serde_json::from_slice(&base64url_decode(payload)?).ok()?;
    claims
        .preferred_username
        .or(claims.email)
        .filter(|address| address.contains('@'))
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding (RFC 4648 §5), as PKCE and JWTs write it.
pub fn base64url(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            text.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    text
}

/// Base64url read back, with or without padding; `None` for any other character.
pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
        let value = ALPHABET.iter().position(|&a| a == c)? as u32;
        bits = bits << 6 | value;
        held += 6;
        if held >= 8 {
            held -= 8;
            bytes.push((bits >> held & 0xFF) as u8);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn a_granted_token_runs_out_a_minute_early() {
        let body = r#"{"access_token":"ya29.a","expires_in":3599,"refresh_token":"1//r","scope":"x","token_type":"Bearer"}"#;
        let granted = token_reply(200, body, NOW).expect("granted");
        assert_eq!(granted.expires_at_ms, NOW + 3_599_000);
        assert_eq!(granted.refresh_token.as_deref(), Some("1//r"));
        assert!(granted.fresh(NOW + 3_500_000));
        assert!(!granted.fresh(NOW + 3_540_000));
    }

    #[test]
    fn a_refusal_says_whether_to_sign_in_again() {
        let expired =
            r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#;
        assert_eq!(token_reply(400, expired, NOW), Err(Refused::SignInExpired));
        let aad = r#"{"error":"invalid_grant","error_description":"AADSTS700082: The refresh token has expired due to inactivity.\r\nTrace ID: x"}"#;
        assert_eq!(token_reply(400, aad, NOW), Err(Refused::SignInExpired));
        let admin = "AADSTS90094: The grant requires admin permission.";
        assert_eq!(refusal("access_denied", Some(admin)), Refused::NeedsAdmin);
        assert_eq!(refusal("access_denied", None), Refused::Declined);
        let other = "AADSTS50011: The redirect URI does not match.\r\nTrace ID: 1";
        assert_eq!(
            refusal("invalid_request", Some(other)),
            Refused::Other("AADSTS50011: The redirect URI does not match.".into())
        );
        assert!(matches!(
            token_reply(502, "<html>", NOW),
            Err(Refused::Other(_))
        ));
    }

    #[test]
    fn the_account_comes_from_the_id_token() {
        let claims = br#"{"aud":"x","preferred_username":"me@contoso.com","name":"Me"}"#;
        let token = format!("e30.{}.sig", base64url(claims));
        assert_eq!(id_token_account(&token).as_deref(), Some("me@contoso.com"));
        let google = format!("e30.{}.sig", base64url(br#"{"email":"me@gmail.com"}"#));
        assert_eq!(id_token_account(&google).as_deref(), Some("me@gmail.com"));
        assert_eq!(id_token_account("not a token"), None);
    }

    #[test]
    fn base64url_round_trips() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"foob"), "Zm9vYg");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        for bytes in [&b"foobar"[..], b"fo", &[0, 255, 128, 7, 9]] {
            assert_eq!(base64url_decode(&base64url(bytes)).as_deref(), Some(bytes));
        }
        assert_eq!(base64url_decode("Zg=="), Some(b"f".to_vec()));
        assert_eq!(base64url_decode("Z+"), None);
    }

    #[test]
    fn providers_are_named_by_key() {
        for provider in Provider::ALL {
            assert_eq!(Provider::from_key(provider.key()), Some(provider));
        }
        assert_eq!(Provider::from_key("apple"), None);
        assert!(!Provider::Google.scopes().contains("auth/calendar "));
        assert!(Provider::Microsoft.scopes().contains("Calendars.Read"));
    }
}

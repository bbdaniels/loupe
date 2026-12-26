//! The claude.ai fetcher (helpers/LoupeHUD/Services/ClaudeWebFetcher.swift):
//! JSON from claude.ai's internal API, fetched inside a hidden WebKit view
//! that carries the `sessionKey` cookie, so that Cloudflare's challenge
//! (since about 2026-05, a plain request gets a 403 "Just a moment..." page)
//! is run by a real browser engine and the API is called same-origin.
//!
//! Ported here: the decisions. What the in-page fetch's answer means
//! ([`outcome`], [`is_challenge`]), the retry loop ([`json`]: up to 6
//! attempts, 3 s apart, over a [`WebPage`]), the errors and their
//! descriptions, and the constants the web view is built from.
//!
//! The real [`WebPage`] is `platform/claude_web.rs` (macOS only, through
//! objc2-web-kit): WKWebView, WKHTTPCookieStore, `callAsyncJavaScript` in
//! `WKContentWorld.page`, the offscreen NSPanel (1024 by 768, borderless
//! and nonactivating, at (-20000,-20000), one level below the desktop
//! icons, collection behavior transient, ignoresCycle, fullScreenNone,
//! stationary and canJoinAllSpaces, not restorable, snapped back by
//! `windowDidMove`, never ordered out), the navigation delegate that ends
//! the 30 s priming load, and the `userInitiated` activity held during a
//! fetch.

use crate::procs::json_int;
use serde_json::Value;
use std::time::Duration;

pub const ORIGIN: &str = "https://claude.ai";
/// Safari's, so Cloudflare sees a user agent that matches the engine.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.3 Safari/605.1.15";
/// The priming load of `https://claude.ai/`: its Accept header and timeout.
pub const PRIME_ACCEPT: &str = "text/html,application/xhtml+xml";
pub const PRIME_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_ATTEMPTS: u32 = 6;
pub const RETRY_DELAY: Duration = Duration::from_secs(3);
/// The cookie's lifetime from now: 30 days. Domain `.claude.ai`, path "/",
/// secure, in the default (persistent) data store, which keeps
/// `cf_clearance` across polls.
pub const COOKIE_DOMAIN: &str = ".claude.ai";
pub const COOKIE_NAME: &str = "sessionKey";
pub const COOKIE_LIFETIME: Duration = Duration::from_secs(60 * 60 * 24 * 30);
pub const PANEL_SIZE: (f64, f64) = (1024.0, 768.0);
pub const OFFSCREEN_ORIGIN: (f64, f64) = (-20_000.0, -20_000.0);

/// The page script, run with the argument `target` = origin + path. It
/// aborts after 15 s so the call always returns, and answers
/// `{status, ct, body}` as a JSON string.
pub const FETCH_SCRIPT: &str = "const ctrl = new AbortController();
const t = setTimeout(() => ctrl.abort(), 15000);
try {
    const r = await fetch(target, {
        method: 'GET',
        credentials: 'same-origin',
        headers: { 'Accept': 'application/json' },
        signal: ctrl.signal
    });
    const body = await r.text();
    return JSON.stringify({
        status: r.status,
        ct: (r.headers.get('content-type') || ''),
        body: body
    });
} catch (e) {
    return JSON.stringify({ status: 0, ct: '', body: String(e) });
} finally {
    clearTimeout(t);
}";

/// The fetcher's errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeWebError {
    NoContext,
    Timeout,
    /// The managed challenge never cleared.
    CloudflareChallenge,
    /// The session cookie is invalid or a login is required.
    AuthExpired,
    HttpError(i64),
    EmptyResponse,
    /// A WebKit error from the priming load or the script call, with its
    /// localized description (the WebKit half's to fill in).
    WebKit(String),
}

impl ClaudeWebError {
    pub fn localized_description(&self) -> String {
        match self {
            Self::NoContext => "Could not create claude.ai fetch context".into(),
            Self::Timeout => "claude.ai request timed out".into(),
            Self::CloudflareChallenge => "claude.ai is behind a Cloudflare check that did not clear".into(),
            Self::AuthExpired => "claude.ai session expired".into(),
            Self::HttpError(c) => format!("HTTP {c}"),
            Self::EmptyResponse => "Empty response from claude.ai".into(),
            Self::WebKit(d) => d.clone(),
        }
    }
}

/// What one in-page fetch came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    Ok(Vec<u8>),
    Challenge,
    Auth,
    Http(i64),
}

/// A Cloudflare interstitial: an HTML or untyped body carrying one of its
/// marks. `content_type` is already lowercased.
pub fn is_challenge(body: &str, content_type: &str) -> bool {
    if !(content_type.contains("text/html") || content_type.is_empty()) {
        return false;
    }
    ["Just a moment", "challenge-platform", "__cf_chl", "cf-mitigated"].iter().any(|m| body.contains(m))
}

/// The meaning of the script's answer (`raw`: what `callAsyncJavaScript`
/// returned, if it was a string). The order matters: an interstitial can
/// come as 403 or as 200.
///
/// The envelope is read as `JSONSerialization` gives it: `status` must be an
/// integer (`as? Int`; here [`json_int`]), `ct` and `body` default to "".
pub fn outcome(raw: Option<&str>) -> Result<FetchOutcome, ClaudeWebError> {
    let env: Value = raw.and_then(|s| serde_json::from_str(s).ok()).ok_or(ClaudeWebError::EmptyResponse)?;
    let env = env.as_object().ok_or(ClaudeWebError::EmptyResponse)?;
    let status = env.get("status").and_then(json_int).ok_or(ClaudeWebError::EmptyResponse)?;
    let ct = env.get("ct").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let body = env.get("body").and_then(Value::as_str).unwrap_or("");
    Ok(if is_challenge(body, &ct) {
        FetchOutcome::Challenge
    } else if status == 200 && ct.contains("application/json") {
        FetchOutcome::Ok(body.as_bytes().to_vec())
    } else if status == 401 || status == 403 {
        FetchOutcome::Auth
    } else if status == 0 {
        // Aborted or blocked: retry.
        FetchOutcome::Challenge
    } else {
        FetchOutcome::Http(status)
    })
}

/// The level of one of the fetcher's log lines (`logger.info`,
/// `logger.error`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Error,
}

/// The hidden web view, one per app (Swift's `ClaudeWebFetcher.shared`).
pub trait WebPage {
    /// Makes the web view and its panel the first time.
    fn ensure(&mut self) -> Result<(), ClaudeWebError>;
    /// Sets the `sessionKey` cookie.
    fn inject_cookie(&mut self, session_key: &str) -> Result<(), ClaudeWebError>;
    /// Loads `https://claude.ai/` once (30 s timeout); a no-op once primed.
    fn prime(&mut self) -> Result<(), ClaudeWebError>;
    /// Runs [`FETCH_SCRIPT`] on `ORIGIN + path` and returns its answer if it
    /// was a string.
    fn run_script(&mut self, target: &str) -> Result<Option<String>, ClaudeWebError>;
    /// Waits between attempts.
    fn sleep(&mut self, d: Duration);
    /// Writes one of the retry loop's lines to the `ClaudeWebFetcher`
    /// category. Every value in them is a number, which os.Logger shows
    /// publicly.
    fn log(&mut self, level: LogLevel, line: String);
}

/// The priming load's waiters (Swift's `loadContinuation` and
/// `loadTimeoutWork`). Swift keeps one continuation, so a second fetch that
/// primes while the first one's load is in flight overwrites it, and the
/// first fetch never returns. Here the second fetch joins the load in
/// flight: the load's end, or its 30 s timeout, answers every waiter. A
/// timeout acts only on the load it was scheduled for.
#[derive(Debug)]
pub struct PrimeLoad<W> {
    waiters: Vec<W>,
    generation: u64,
}

impl<W> Default for PrimeLoad<W> {
    fn default() -> Self {
        Self { waiters: Vec::new(), generation: 0 }
    }
}

impl<W> PrimeLoad<W> {
    /// Adds `w`. Some(generation) when no load was in flight: the caller
    /// starts one and schedules its timeout for that generation.
    pub fn join(&mut self, w: W) -> Option<u64> {
        let start = self.waiters.is_empty();
        self.waiters.push(w);
        if start {
            self.generation += 1;
            Some(self.generation)
        } else {
            None
        }
    }

    /// The load finished or failed: every waiter, to answer.
    pub fn finish(&mut self) -> Vec<W> {
        std::mem::take(&mut self.waiters)
    }

    /// The timeout of load `generation` fired: its waiters, or none when
    /// that load has already ended.
    pub fn time_out(&mut self, generation: u64) -> Vec<W> {
        if generation == self.generation {
            self.finish()
        } else {
            Vec::new()
        }
    }
}

/// `json(path:sessionKey:)`: a claude.ai API path's JSON body. The cookie
/// is set before every fetch; the challenge gets six tries, three seconds
/// apart, with Swift's log line before each wait, after a fetch that took
/// more than one try, and when the sixth fails.
pub fn json(page: &mut dyn WebPage, path: &str, session_key: &str) -> Result<Vec<u8>, ClaudeWebError> {
    page.ensure()?;
    page.inject_cookie(session_key)?;
    page.prime()?;
    let target = format!("{ORIGIN}{path}");
    for attempt in 1..=MAX_ATTEMPTS {
        match outcome(page.run_script(&target)?.as_deref())? {
            FetchOutcome::Ok(data) => {
                if attempt > 1 {
                    page.log(LogLevel::Info, format!("claude.ai fetch cleared after {attempt} attempts"));
                }
                return Ok(data);
            }
            FetchOutcome::Challenge => {
                if attempt == MAX_ATTEMPTS {
                    page.log(LogLevel::Error, format!("Cloudflare challenge unresolved after {MAX_ATTEMPTS} attempts"));
                    return Err(ClaudeWebError::CloudflareChallenge);
                }
                page.log(
                    LogLevel::Info,
                    format!("Cloudflare not cleared (attempt {attempt}/{MAX_ATTEMPTS}); waiting {}s", RETRY_DELAY.as_secs()),
                );
                page.sleep(RETRY_DELAY);
            }
            FetchOutcome::Auth => return Err(ClaudeWebError::AuthExpired),
            FetchOutcome::Http(code) => return Err(ClaudeWebError::HttpError(code)),
        }
    }
    Err(ClaudeWebError::CloudflareChallenge)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(status: i64, ct: &str, body: &str) -> String {
        serde_json::json!({"status": status, "ct": ct, "body": body}).to_string()
    }

    #[test]
    fn a_json_200_is_the_answer() {
        assert_eq!(outcome(Some(&env(200, "application/json; charset=utf-8", "[]"))), Ok(FetchOutcome::Ok(b"[]".to_vec())));
        assert_eq!(outcome(Some(&env(200, "Application/JSON", "{}"))), Ok(FetchOutcome::Ok(b"{}".to_vec())));
    }

    #[test]
    fn a_cloudflare_page_is_a_challenge_whatever_its_status() {
        assert_eq!(outcome(Some(&env(403, "text/html; charset=UTF-8", "<title>Just a moment...</title>"))), Ok(FetchOutcome::Challenge));
        assert_eq!(outcome(Some(&env(200, "", "/cdn-cgi/challenge-platform/h/b"))), Ok(FetchOutcome::Challenge));
        assert_eq!(outcome(Some(&env(200, "text/html", "window.__cf_chl_opt"))), Ok(FetchOutcome::Challenge));
        // A JSON body that mentions a mark is not a challenge.
        assert_eq!(outcome(Some(&env(200, "application/json", "\"Just a moment\""))), Ok(FetchOutcome::Ok(b"\"Just a moment\"".to_vec())));
        // An aborted fetch is retried as a challenge.
        assert_eq!(outcome(Some(&env(0, "", "AbortError: The operation was aborted."))), Ok(FetchOutcome::Challenge));
    }

    #[test]
    fn statuses_401_and_403_mean_the_session_expired_and_others_are_http_errors() {
        assert_eq!(outcome(Some(&env(401, "application/json", "{}"))), Ok(FetchOutcome::Auth));
        assert_eq!(outcome(Some(&env(403, "text/html", "<p>Forbidden</p>"))), Ok(FetchOutcome::Auth));
        assert_eq!(outcome(Some(&env(500, "application/json", "{}"))), Ok(FetchOutcome::Http(500)));
        // A 200 that is not JSON is an HTTP error too.
        assert_eq!(outcome(Some(&env(200, "text/plain", "ok"))), Ok(FetchOutcome::Http(200)));
    }

    #[test]
    fn an_answer_without_an_integer_status_is_an_empty_response() {
        assert_eq!(outcome(None), Err(ClaudeWebError::EmptyResponse));
        assert_eq!(outcome(Some("not json")), Err(ClaudeWebError::EmptyResponse));
        assert_eq!(outcome(Some(r#"{"status":"200"}"#)), Err(ClaudeWebError::EmptyResponse));
        assert_eq!(outcome(Some(r#"{"status":200.0,"ct":"application/json","body":"1"}"#)), Ok(FetchOutcome::Ok(b"1".to_vec())));
        // Missing ct and body default to "", which reads as a challenge mark only with a mark.
        assert_eq!(outcome(Some(r#"{"status":204}"#)), Ok(FetchOutcome::Http(204)));
    }

    /// A page whose script answers come from a list.
    struct Page {
        answers: Vec<Result<Option<String>, ClaudeWebError>>,
        calls: Vec<String>,
    }

    impl WebPage for Page {
        fn ensure(&mut self) -> Result<(), ClaudeWebError> {
            self.calls.push("ensure".into());
            Ok(())
        }
        fn inject_cookie(&mut self, k: &str) -> Result<(), ClaudeWebError> {
            self.calls.push(format!("cookie {k}"));
            Ok(())
        }
        fn prime(&mut self) -> Result<(), ClaudeWebError> {
            self.calls.push("prime".into());
            Ok(())
        }
        fn run_script(&mut self, target: &str) -> Result<Option<String>, ClaudeWebError> {
            self.calls.push(format!("fetch {target}"));
            self.answers.remove(0)
        }
        fn sleep(&mut self, d: Duration) {
            self.calls.push(format!("sleep {}", d.as_secs()));
        }
        fn log(&mut self, level: LogLevel, line: String) {
            self.calls.push(format!("{level:?}: {line}"));
        }
    }

    #[test]
    fn the_challenge_is_retried_three_seconds_apart_until_it_clears() {
        let cf = || Ok(Some(env(403, "text/html", "Just a moment")));
        let mut page = Page { answers: vec![cf(), cf(), Ok(Some(env(200, "application/json", "[1]")))], calls: vec![] };
        assert_eq!(json(&mut page, "/api/organizations", "made-up-key"), Ok(b"[1]".to_vec()));
        assert_eq!(
            page.calls,
            [
                "ensure",
                "cookie made-up-key",
                "prime",
                "fetch https://claude.ai/api/organizations",
                "Info: Cloudflare not cleared (attempt 1/6); waiting 3s",
                "sleep 3",
                "fetch https://claude.ai/api/organizations",
                "Info: Cloudflare not cleared (attempt 2/6); waiting 3s",
                "sleep 3",
                "fetch https://claude.ai/api/organizations",
                "Info: claude.ai fetch cleared after 3 attempts",
            ]
        );
    }

    #[test]
    fn a_second_prime_during_a_load_joins_it_and_the_load_answers_both() {
        let mut load = PrimeLoad::default();
        assert_eq!(load.join("first"), Some(1), "the first waiter starts the load");
        assert_eq!(load.join("second"), None, "the second joins it rather than replace the first");
        assert_eq!(load.finish(), ["first", "second"]);
        // Load 1's timeout fires after it ended: nothing to answer.
        assert!(load.time_out(1).is_empty());
        // A later load times out on its own timer, not on an earlier one's.
        assert_eq!(load.join("third"), Some(2));
        assert!(load.time_out(1).is_empty());
        assert_eq!(load.time_out(2), ["third"]);
        assert!(load.finish().is_empty());
    }

    #[test]
    fn a_fetch_that_clears_at_once_logs_nothing_and_one_that_never_clears_logs_the_give_up() {
        let mut page = Page { answers: vec![Ok(Some(env(200, "application/json", "[]")))], calls: vec![] };
        assert_eq!(json(&mut page, "/x", "k"), Ok(b"[]".to_vec()));
        assert!(!page.calls.iter().any(|c| c.starts_with("Info") || c.starts_with("Error")));

        let mut page = Page { answers: (0..6).map(|_| Ok(Some(env(0, "", "")))).collect(), calls: vec![] };
        assert_eq!(json(&mut page, "/x", "k"), Err(ClaudeWebError::CloudflareChallenge));
        let logs: Vec<&String> = page.calls.iter().filter(|c| c.starts_with("Info") || c.starts_with("Error")).collect();
        assert_eq!(logs.len(), 6);
        assert_eq!(logs[4], "Info: Cloudflare not cleared (attempt 5/6); waiting 3s");
        assert_eq!(logs[5], "Error: Cloudflare challenge unresolved after 6 attempts");
        assert_eq!(page.calls.last().unwrap(), "Error: Cloudflare challenge unresolved after 6 attempts");
    }

    #[test]
    fn six_challenges_give_up_and_an_auth_or_http_answer_ends_at_once() {
        let cf = || Ok(Some(env(0, "", "")));
        let mut page = Page { answers: (0..6).map(|_| cf()).collect(), calls: vec![] };
        assert_eq!(json(&mut page, "/x", "k"), Err(ClaudeWebError::CloudflareChallenge));
        assert_eq!(page.calls.iter().filter(|c| c.starts_with("fetch")).count(), 6);
        assert_eq!(page.calls.iter().filter(|c| c.starts_with("sleep")).count(), 5);

        let mut page = Page { answers: vec![Ok(Some(env(401, "", "")))], calls: vec![] };
        assert_eq!(json(&mut page, "/x", "k"), Err(ClaudeWebError::AuthExpired));
        let mut page = Page { answers: vec![Ok(Some(env(502, "text/html", "Bad gateway")))], calls: vec![] };
        assert_eq!(json(&mut page, "/x", "k"), Err(ClaudeWebError::HttpError(502)));
        let mut page = Page { answers: vec![Ok(None)], calls: vec![] };
        assert_eq!(json(&mut page, "/x", "k"), Err(ClaudeWebError::EmptyResponse));
    }
}

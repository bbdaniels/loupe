//! The claude.ai usage service (helpers/LoupeHUD/Services/UsageService.swift):
//! the subscription usage (the 5 hour and weekly windows) from the private
//! endpoint behind https://claude.ai/settings/usage, authenticated by the
//! `sessionKey` cookie kept in the secrets vault and refreshed from Arc when
//! it is missing or expired, and cached in `~/.claude/hud/usage/usage.json`.
//!
//! Ported here: the state the panel shows ([`UsageService`]'s fields), the
//! refresh with its single Arc retry and its error messages, organization
//! discovery, the staleness rule, the cookie helpers and the cache. The
//! effects sit behind [`UsageFetcher`] (claude.ai, through the hidden web
//! view of [`super::claude_web`]), [`CookieVault`] (the secrets vault) and
//! [`ArcCookieSource`].
//!
//! The main-actor `@Published` plumbing is [`refresh_shared`] and
//! [`UsageService::cookie_changed`]: a fetch runs on a copy off the main
//! thread and writes back only what it changed. The repeating 300 s timer
//! that calls it (plus once at start, which Swift does from `init`) is the
//! panel's, `platform::usage`; [`POLL_INTERVAL`] is the period it uses.
//! The log lines are in Swift's category, UsageService.

use super::arc_cookie::ArcCookieSource;
use super::claude_web::ClaudeWebError;
use super::secrets_vault::{Key, SecretsVault};
use super::usage_models::{input, object, required, string, CachedUsage, DecodeError, UsageResponse, UsageWindow};
use crate::log::{self, Level};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const LOG_CATEGORY: &str = "UsageService";

pub const POLL_INTERVAL: Duration = Duration::from_secs(300);
/// About six missed polls.
pub const STALE_AFTER: f64 = 1800.0;

pub const NO_COOKIE: &str = "No claude.ai cookie configured, and none could be read from Arc.";
pub const SESSION_EXPIRED: &str =
    "claude.ai session expired and Arc had no newer cookie. Log in to claude.ai in Arc, or paste a cookie in the info popover.";
pub const CLOUDFLARE_BLOCKED: &str = "Blocked by a claude.ai Cloudflare check. Open claude.ai in your browser, then refresh.";
pub const TIMED_OUT: &str = "claude.ai timed out. Will retry on the next poll.";

/// The service's own errors (Swift's `UsageError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageError {
    /// Never thrown in the Swift either; kept for its description.
    BadUrl,
    HttpError(i64),
    NoOrganization,
    SchemaDrift,
}

impl UsageError {
    pub fn localized_description(self) -> String {
        match self {
            Self::BadUrl => "Invalid URL".into(),
            Self::HttpError(c) => format!("HTTP {c}"),
            Self::NoOrganization => "No organization found".into(),
            Self::SchemaDrift => "claude.ai changed the usage response format".into(),
        }
    }
}

/// Anything a fetch can throw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    Web(ClaudeWebError),
    Usage(UsageError),
    Decode(DecodeError),
}

impl FetchError {
    pub fn localized_description(&self) -> String {
        match self {
            Self::Web(e) => e.localized_description(),
            Self::Usage(e) => e.localized_description(),
            Self::Decode(e) => e.localized_description().into(),
        }
    }

    /// `isAuthFailure`: an expired session, or HTTP 401 or 403 from either
    /// error type.
    pub fn is_auth_failure(&self) -> bool {
        matches!(
            self,
            Self::Web(ClaudeWebError::AuthExpired)
                | Self::Web(ClaudeWebError::HttpError(401 | 403))
                | Self::Usage(UsageError::HttpError(401 | 403))
        )
    }
}

impl From<ClaudeWebError> for FetchError {
    fn from(e: ClaudeWebError) -> Self {
        Self::Web(e)
    }
}
impl From<UsageError> for FetchError {
    fn from(e: UsageError) -> Self {
        Self::Usage(e)
    }
}
impl From<DecodeError> for FetchError {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}

/// The message a failed refresh leaves for the panel (the catch clauses
/// after the auth retry).
/// The log line of a failed fetch. A 401 or 403 and any other failure name
/// the error, which Swift leaves private.
fn log_failure(e: &FetchError) {
    match e {
        e if e.is_auth_failure() => log::private(LOG_CATEGORY, Level::Error, &format!("Auth failed: {}", e.localized_description())),
        FetchError::Web(ClaudeWebError::CloudflareChallenge) => log::error(LOG_CATEGORY, "Cloudflare challenge unresolved"),
        FetchError::Web(ClaudeWebError::Timeout) => log::error(LOG_CATEGORY, "Fetch timed out"),
        e => log::private(LOG_CATEGORY, Level::Error, &format!("Fetch failed: {}", e.localized_description())),
    }
}

/// The first 700 bytes of a reply, as the log shows them.
fn head(data: &[u8]) -> String {
    match std::str::from_utf8(&data[..data.len().min(700)]) {
        Ok(s) => s.to_string(),
        Err(_) => format!("<non-utf8 {}B>", data.len()),
    }
}

pub fn error_message(e: &FetchError) -> String {
    match e {
        e if e.is_auth_failure() => SESSION_EXPIRED.into(),
        FetchError::Web(ClaudeWebError::CloudflareChallenge) => CLOUDFLARE_BLOCKED.into(),
        FetchError::Web(ClaudeWebError::Timeout) => TIMED_OUT.into(),
        e => format!("Failed: {}", e.localized_description()),
    }
}

/// The first organization's uuid in `/api/organizations` (a plain
/// `JSONDecoder` over `[{uuid}]`).
pub fn first_org_uuid(data: &[u8]) -> Result<String, FetchError> {
    let v = input(data)?;
    let orgs = v.as_array().ok_or(DecodeError::Format)?;
    let uuids = orgs.iter().map(|o| required(object(o)?, "uuid", string)).collect::<Result<Vec<_>, _>>()?;
    uuids.into_iter().next().ok_or(FetchError::Usage(UsageError::NoOrganization))
}

/// The usage payload, decoded, with the drift guard.
pub fn usage_from(data: &[u8]) -> Result<UsageResponse, FetchError> {
    let decoded = UsageResponse::decode(data).inspect_err(|e| {
        log::error(LOG_CATEGORY, &format!("Usage decode failed: {e:?} payload: {}", head(data)));
    })?;
    if decoded.is_schema_drift() {
        log::error(LOG_CATEGORY, &format!("Usage decoded to all-nil windows (schema drift?) payload: {}", head(data)));
        return Err(UsageError::SchemaDrift.into());
    }
    Ok(decoded)
}

/// claude.ai's JSON API, as `ClaudeWebFetcher.shared.json(path:sessionKey:)`.
/// The real one is `platform::claude_web::ClaudeWebFetcher`, which holds
/// the `userInitiated` activity around [`super::claude_web::json`]. A bare
/// [`super::claude_web::WebPage`] is deliberately not a fetcher, so no
/// caller can reach the web view without that activity.
pub trait UsageFetcher {
    fn json(&mut self, path: &str, session_key: &str) -> Result<Vec<u8>, ClaudeWebError>;
}

/// The cookie's place in the secrets vault.
pub trait CookieVault {
    fn is_unlocked(&self) -> bool;
    fn cookie(&self) -> Option<String>;
    fn set_cookie(&self, value: Option<String>);
}

impl CookieVault for SecretsVault {
    fn is_unlocked(&self) -> bool {
        SecretsVault::is_unlocked(self)
    }
    fn cookie(&self) -> Option<String> {
        self.read(Key::ClaudeAiCookie)
    }
    fn set_cookie(&self, value: Option<String>) {
        self.write(Key::ClaudeAiCookie, value);
    }
}

/// `saveCookie`: trimmed of whitespace and newlines; an empty cookie
/// clears it. Rust's `trim` (Unicode White_Space) stands for
/// `CharacterSet.whitespacesAndNewlines`; the two differ on no character a
/// pasted cookie holds.
pub fn save_cookie(vault: &dyn CookieVault, cookie: &str) {
    let trimmed = cookie.trim();
    vault.set_cookie((!trimmed.is_empty()).then(|| trimmed.to_string()));
    log::info(LOG_CATEGORY, "claude.ai cookie saved to vault");
}

/// `deleteCookie`.
pub fn delete_cookie(vault: &dyn CookieVault) {
    vault.set_cookie(None);
    log::info(LOG_CATEGORY, "claude.ai cookie deleted from vault");
}

/// `adoptArcCookie(replacing:)`: Arc's `sessionKey` when it differs from
/// `current`, saved and returned. None when Arc is not reachable, has no
/// cookie or has the same one, and while the vault is locked, since a write
/// then would save a blob holding only this cookie.
///
/// Kept from Swift: the cookie is compared and returned untrimmed, though
/// [`save_cookie`] stores it trimmed.
pub fn adopt_arc_cookie(vault: &dyn CookieVault, arc: &dyn ArcCookieSource, current: Option<&str>) -> Option<String> {
    if !vault.is_unlocked() {
        return None;
    }
    let fresh = arc.session_key()?;
    if Some(fresh.as_str()) == current {
        return None;
    }
    save_cookie(vault, &fresh);
    log::info(LOG_CATEGORY, "claude.ai cookie imported from Arc");
    Some(fresh)
}

/// `~/.claude/hud/usage/usage.json`.
pub fn cache_path_under(home: &Path) -> PathBuf {
    home.join(".claude/hud/usage/usage.json")
}

/// `loadCachedUsage`: None when the file is missing or does not decode.
pub fn load_cache(path: &Path) -> Option<CachedUsage> {
    CachedUsage::decode(&std::fs::read(path).ok()?).ok()
}

/// `saveCachedUsage`: written whole (FileManager's `createFile` writes
/// atomically), errors ignored. Swift creates the directory once, when the
/// cache path is first used; here it is made before each write.
pub fn save_cache(path: &Path, cached: &CachedUsage) {
    let Some(text) = cached.encoded() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension(format!("json.tmp{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The service's effects.
pub struct Effects<'a> {
    pub fetcher: &'a mut dyn UsageFetcher,
    pub vault: &'a dyn CookieVault,
    pub arc: &'a dyn ArcCookieSource,
    /// Seconds since 1970.
    pub now: &'a dyn Fn() -> f64,
}

/// What the panel shows, and the organization it last used.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageService {
    pub usage: Option<UsageResponse>,
    /// Seconds since 1970.
    pub last_fetched: Option<f64>,
    pub error_message: Option<String>,
    pub has_cookie: bool,
    /// True during a refresh; the panel's spinner. A synchronous refresh
    /// sets it and clears it before returning; it is kept for the panel's
    /// asynchronous one.
    pub is_loading: bool,
    pub org_uuid: Option<String>,
    pub cache_path: PathBuf,
}

impl UsageService {
    /// `init` without the polling: the cookie's presence and the cache.
    pub fn new(vault: &dyn CookieVault, cache_path: PathBuf) -> Self {
        let mut s = Self {
            usage: None,
            last_fetched: None,
            error_message: None,
            has_cookie: vault.cookie().is_some(),
            is_loading: false,
            org_uuid: None,
            cache_path,
        };
        if let Some(cached) = load_cache(&s.cache_path) {
            s.usage = Some(cached.usage);
            s.last_fetched = Some(cached.fetched_at);
            s.org_uuid = Some(cached.org_uuid);
        }
        s
    }

    /// `refresh()`: fetch and cache the usage, or leave a message.
    pub fn refresh(&mut self, fx: &mut Effects) {
        let cookie = find_cookie(fx);
        if let Some(cookie) = self.begin(cookie) {
            self.fetch_with(cookie, fx);
        }
    }

    /// The refresh's start, once [`find_cookie`] has looked: with no cookie
    /// it leaves its message and ends (never showing the spinner); with one
    /// it shows the spinner, clears the message and returns the cookie.
    pub fn begin(&mut self, cookie: Option<String>) -> Option<String> {
        let Some(cookie) = cookie else {
            self.error_message = Some(NO_COOKIE.into());
            self.has_cookie = false;
            return None;
        };
        self.has_cookie = true;
        self.is_loading = true;
        self.error_message = None;
        Some(cookie)
    }

    /// The refresh's fetch with its single Arc retry, after [`Self::begin`];
    /// it ends with the spinner off.
    pub fn fetch_with(&mut self, mut cookie: String, fx: &mut Effects) {
        let mut tried_arc = false;
        loop {
            match self.fetch_and_store(fx, &cookie) {
                Ok(()) => break,
                Err(e) => {
                    if e.is_auth_failure() && !tried_arc {
                        // The stored cookie expired. Arc stays logged in to
                        // claude.ai, so take its current sessionKey and retry once.
                        if let Some(fresh) = adopt_arc_cookie(fx.vault, fx.arc, Some(&cookie)) {
                            tried_arc = true;
                            cookie = fresh;
                            self.org_uuid = None;
                            continue;
                        }
                    }
                    self.error_message = Some(error_message(&e));
                    log_failure(&e);
                    break;
                }
            }
        }
        self.is_loading = false;
    }

    /// Each field `after` changed from `before` written here, the others
    /// left as they are now: a fetch run on a copy taken at `before` writes
    /// back only what it wrote, as Swift's refresh writes the one published
    /// object field by field, so a change made meanwhile (the cookie row's
    /// `has_cookie`, the organization a cookie change forgot) stands.
    pub fn take_changes(&mut self, before: &Self, after: &Self) {
        if after.usage != before.usage {
            self.usage = after.usage.clone();
        }
        if after.last_fetched != before.last_fetched {
            self.last_fetched = after.last_fetched;
        }
        if after.error_message != before.error_message {
            self.error_message = after.error_message.clone();
        }
        if after.has_cookie != before.has_cookie {
            self.has_cookie = after.has_cookie;
        }
        if after.is_loading != before.is_loading {
            self.is_loading = after.is_loading;
        }
        if after.org_uuid != before.org_uuid {
            self.org_uuid = after.org_uuid.clone();
        }
    }

    /// Kept from Swift: a discovered organization is kept even when the
    /// usage fetch after it fails.
    fn fetch_and_store(&mut self, fx: &mut Effects, cookie: &str) -> Result<(), FetchError> {
        if self.org_uuid.is_none() {
            self.org_uuid = Some(first_org_uuid(&fx.fetcher.json("/api/organizations", cookie)?)?);
        }
        let uuid = self.org_uuid.clone().ok_or(UsageError::NoOrganization)?;
        let fetched = usage_from(&fx.fetcher.json(&format!("/api/organizations/{uuid}/usage"), cookie)?)?;
        self.usage = Some(fetched.clone());
        let percent = |w: &Option<UsageWindow>| w.as_ref().map_or(-1.0, |w| w.utilization);
        log::info(LOG_CATEGORY, &format!("Usage refreshed: 5h={}% 7d={}%", percent(&fetched.five_hour), percent(&fetched.seven_day)));
        let now = (fx.now)();
        self.last_fetched = Some(now);
        // Swift calls `Date()` twice; one clock reading serves both here.
        save_cache(&self.cache_path, &CachedUsage { usage: fetched, org_uuid: uuid, fetched_at: now });
        Ok(())
    }

    /// `isStale`: old data. With no fetch time, any data counts as stale.
    pub fn is_stale(&self, now: f64) -> bool {
        match self.last_fetched {
            None => self.usage.is_some(),
            Some(t) => now - t > STALE_AFTER,
        }
    }

    /// `cookieDidChange()`: the panel's cookie field changed it.
    pub fn cookie_did_change(&mut self, fx: &mut Effects) {
        self.cookie_changed(fx.vault);
        self.refresh(fx);
    }

    /// `cookieDidChange()`'s part before its `Task`: the cookie row and the
    /// badge follow the vault at once, and the organization is forgotten.
    pub fn cookie_changed(&mut self, vault: &dyn CookieVault) {
        self.has_cookie = vault.cookie().is_some();
        self.org_uuid = None;
    }
}

/// The cookie a refresh uses: the vault's, else Arc's (saved). Arc's
/// DevTools can take seconds, so a panel looks it up before showing the
/// spinner, as Swift's `guard var cookie` comes before `isLoading = true`.
pub fn find_cookie(fx: &Effects) -> Option<String> {
    fx.vault.cookie().or_else(|| adopt_arc_cookie(fx.vault, fx.arc, None))
}

/// [`UsageService::refresh`] for a panel that reads `published` while the
/// fetch runs elsewhere: the cookie is looked up with nothing held, the
/// start is published (`notify` after it), the fetch runs on a copy, and
/// only what the fetch changed is written back ([`UsageService::take_changes`])
/// and published. With no cookie, only the message is published: the spinner
/// never shows. The caller runs one at a time, holding the fetcher.
pub fn refresh_shared(published: &Mutex<UsageService>, fx: &mut Effects, notify: &dyn Fn()) {
    let lock = || published.lock().unwrap_or_else(|p| p.into_inner());
    let cookie = find_cookie(fx);
    let (cookie, before) = {
        let mut p = lock();
        let cookie = p.begin(cookie);
        (cookie, p.clone())
    };
    notify();
    let Some(cookie) = cookie else { return };
    let mut after = before.clone();
    after.fetch_with(cookie, fx);
    lock().take_changes(&before, &after);
    notify();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const USAGE: &str = r#"{"five_hour":{"utilization":12.5,"resets_at":"2026-04-05T02:00:00.352727+00:00"},"seven_day":{"utilization":40,"resets_at":null}}"#;

    struct Vault {
        unlocked: bool,
        cookie: RefCell<Option<String>>,
    }

    impl Vault {
        fn with(cookie: Option<&str>) -> Self {
            Self { unlocked: true, cookie: RefCell::new(cookie.map(String::from)) }
        }
    }

    impl CookieVault for Vault {
        fn is_unlocked(&self) -> bool {
            self.unlocked
        }
        fn cookie(&self) -> Option<String> {
            if self.unlocked { self.cookie.borrow().clone() } else { None }
        }
        fn set_cookie(&self, value: Option<String>) {
            *self.cookie.borrow_mut() = value;
        }
    }

    struct Arc(Option<&'static str>, RefCell<u32>);

    impl ArcCookieSource for Arc {
        fn session_key(&self) -> Option<String> {
            *self.1.borrow_mut() += 1;
            self.0.map(String::from)
        }
    }

    /// Answers by cookie and path; records each call.
    struct Fetcher {
        answers: HashMap<(String, String), Result<Vec<u8>, ClaudeWebError>>,
        calls: Vec<(String, String)>,
    }

    impl Fetcher {
        fn new(answers: &[(&str, &str, Result<&str, ClaudeWebError>)]) -> Self {
            Self {
                answers: answers.iter().map(|(k, p, a)| ((k.to_string(), p.to_string()), a.clone().map(|s| s.as_bytes().to_vec()))).collect(),
                calls: vec![],
            }
        }
    }

    impl UsageFetcher for Fetcher {
        fn json(&mut self, path: &str, key: &str) -> Result<Vec<u8>, ClaudeWebError> {
            self.calls.push((key.into(), path.into()));
            self.answers.get(&(key.into(), path.into())).cloned().unwrap_or(Err(ClaudeWebError::HttpError(404)))
        }
    }

    /// A web page that answers nothing, to ask the trait system about.
    struct BarePage;

    impl crate::account::claude_web::WebPage for BarePage {
        fn ensure(&mut self) -> Result<(), ClaudeWebError> {
            Ok(())
        }
        fn inject_cookie(&mut self, _: &str) -> Result<(), ClaudeWebError> {
            Ok(())
        }
        fn prime(&mut self) -> Result<(), ClaudeWebError> {
            Ok(())
        }
        fn run_script(&mut self, _: &str) -> Result<Option<String>, ClaudeWebError> {
            Ok(None)
        }
        fn sleep(&mut self, _: std::time::Duration) {}
        fn log(&mut self, _: crate::account::claude_web::LogLevel, _: String) {}
    }

    #[test]
    fn a_bare_web_page_is_not_a_usage_fetcher_so_no_caller_skips_the_fetcher() {
        // An inherent method bounded on UsageFetcher wins over the trait
        // fallback exactly when the type is a UsageFetcher.
        struct Probe<T>(std::marker::PhantomData<T>);
        trait Fallback {
            fn is_fetcher(&self) -> bool {
                false
            }
        }
        impl<T> Fallback for Probe<T> {}
        impl<T: UsageFetcher> Probe<T> {
            #[allow(dead_code)]
            fn is_fetcher(&self) -> bool {
                true
            }
        }
        assert!(Probe::<Fetcher>(std::marker::PhantomData).is_fetcher());
        assert!(!Probe::<BarePage>(std::marker::PhantomData).is_fetcher());
        let _ = crate::account::claude_web::json(&mut BarePage, "/x", "made-up-key");
    }

    fn temp_cache(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("loupe-hud-usage-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        cache_path_under(&dir)
    }

    fn run(service: &mut UsageService, fetcher: &mut Fetcher, vault: &Vault, arc: &Arc) {
        let now = || 1_780_000_000.0;
        service.refresh(&mut Effects { fetcher, vault, arc, now: &now });
    }

    #[test]
    fn a_refresh_discovers_the_organization_fetches_and_caches_the_usage() {
        let path = temp_cache("fetch");
        let vault = Vault::with(Some("made-up-cookie"));
        let arc = Arc(None, RefCell::new(0));
        let mut f = Fetcher::new(&[
            ("made-up-cookie", "/api/organizations", Ok(r#"[{"uuid":"org-a","name":"A"},{"uuid":"org-b"}]"#)),
            ("made-up-cookie", "/api/organizations/org-a/usage", Ok(USAGE)),
        ]);
        let mut s = UsageService::new(&vault, path.clone());
        assert!(s.has_cookie && s.usage.is_none());
        run(&mut s, &mut f, &vault, &arc);
        assert_eq!(s.error_message, None);
        assert!(!s.is_loading);
        assert_eq!(s.org_uuid.as_deref(), Some("org-a"));
        assert_eq!(s.usage.as_ref().unwrap().five_hour.as_ref().unwrap().utilization, 12.5);
        assert_eq!(s.last_fetched, Some(1_780_000_000.0));
        assert_eq!(*arc.1.borrow(), 0);

        // A new service reads it back from the cache, organization and all,
        // and fetches the usage without discovering again.
        let mut again = UsageService::new(&vault, path.clone());
        assert_eq!(again.org_uuid.as_deref(), Some("org-a"));
        assert_eq!(again.last_fetched, Some(1_780_000_000.0));
        let cached = again.usage.clone().unwrap();
        assert_eq!(cached.seven_day.as_ref().unwrap().utilization, 40.0);
        // `.iso8601` wrote whole seconds.
        assert_eq!(cached.five_hour.unwrap().resets_at, Some(1_775_354_400.0));
        f.calls.clear();
        run(&mut again, &mut f, &vault, &arc);
        assert_eq!(f.calls, [("made-up-cookie".into(), "/api/organizations/org-a/usage".into())]);
        std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn with_no_cookie_anywhere_the_refresh_says_so() {
        let vault = Vault::with(None);
        let arc = Arc(None, RefCell::new(0));
        let mut s = UsageService::new(&vault, temp_cache("none"));
        s.has_cookie = true;
        run(&mut s, &mut Fetcher::new(&[]), &vault, &arc);
        assert_eq!(s.error_message.as_deref(), Some(NO_COOKIE));
        assert!(!s.has_cookie);
        assert_eq!(*arc.1.borrow(), 1);
    }

    #[test]
    fn a_missing_cookie_is_taken_from_arc_and_saved() {
        let vault = Vault::with(None);
        let arc = Arc(Some("made-up-arc"), RefCell::new(0));
        let mut f = Fetcher::new(&[
            ("made-up-arc", "/api/organizations", Ok(r#"[{"uuid":"o"}]"#)),
            ("made-up-arc", "/api/organizations/o/usage", Ok(USAGE)),
        ]);
        let path = temp_cache("arc");
        let mut s = UsageService::new(&vault, path.clone());
        run(&mut s, &mut f, &vault, &arc);
        assert_eq!(s.error_message, None);
        assert_eq!(vault.cookie().as_deref(), Some("made-up-arc"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap());
    }

    #[test]
    fn an_expired_cookie_is_replaced_from_arc_once_and_the_organization_found_again() {
        let path = temp_cache("expired");
        let vault = Vault::with(Some("made-up-old"));
        let arc = Arc(Some("made-up-new"), RefCell::new(0));
        let mut f = Fetcher::new(&[
            ("made-up-old", "/api/organizations/cached/usage", Err(ClaudeWebError::AuthExpired)),
            ("made-up-new", "/api/organizations", Ok(r#"[{"uuid":"fresh"}]"#)),
            ("made-up-new", "/api/organizations/fresh/usage", Ok(USAGE)),
        ]);
        let mut s = UsageService::new(&vault, path.clone());
        s.org_uuid = Some("cached".into());
        run(&mut s, &mut f, &vault, &arc);
        assert_eq!(s.error_message, None);
        assert_eq!(s.org_uuid.as_deref(), Some("fresh"));
        assert_eq!(vault.cookie().as_deref(), Some("made-up-new"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap());
    }

    #[test]
    fn an_auth_failure_that_arc_cannot_fix_says_the_session_expired() {
        // Arc has the same cookie.
        let vault = Vault::with(Some("made-up-same"));
        let arc = Arc(Some("made-up-same"), RefCell::new(0));
        let mut f = Fetcher::new(&[("made-up-same", "/api/organizations", Err(ClaudeWebError::HttpError(403)))]);
        let mut s = UsageService::new(&vault, temp_cache("same"));
        run(&mut s, &mut f, &vault, &arc);
        assert_eq!(s.error_message.as_deref(), Some(SESSION_EXPIRED));
        assert!(!s.is_loading);

        // Arc's cookie fails too: one retry only.
        let vault = Vault::with(Some("made-up-a"));
        let arc = Arc(Some("made-up-b"), RefCell::new(0));
        let mut f = Fetcher::new(&[
            ("made-up-a", "/api/organizations", Err(ClaudeWebError::AuthExpired)),
            ("made-up-b", "/api/organizations", Err(ClaudeWebError::HttpError(401))),
        ]);
        let mut s = UsageService::new(&vault, temp_cache("twice"));
        run(&mut s, &mut f, &vault, &arc);
        assert_eq!(s.error_message.as_deref(), Some(SESSION_EXPIRED));
        assert_eq!(f.calls.len(), 2);
        assert_eq!(*arc.1.borrow(), 1);

        // A locked vault does not ask Arc.
        let mut vault = Vault::with(Some("made-up-a"));
        let mut s = UsageService::new(&vault, temp_cache("locked"));
        vault.unlocked = false;
        let arc = Arc(Some("made-up-b"), RefCell::new(0));
        run(&mut s, &mut Fetcher::new(&[]), &vault, &arc);
        assert_eq!(s.error_message.as_deref(), Some(NO_COOKIE));
        assert_eq!(*arc.1.borrow(), 0);
    }

    #[test]
    fn each_other_failure_leaves_its_own_message() {
        let cases: Vec<(Result<&str, ClaudeWebError>, &str)> = vec![
            (Err(ClaudeWebError::CloudflareChallenge), CLOUDFLARE_BLOCKED),
            (Err(ClaudeWebError::Timeout), TIMED_OUT),
            (Err(ClaudeWebError::HttpError(500)), "Failed: HTTP 500"),
            (Err(ClaudeWebError::EmptyResponse), "Failed: Empty response from claude.ai"),
            (Ok("[]"), "Failed: No organization found"),
            (Ok(r#"[{"name":"no uuid"}]"#), "Failed: The data couldn\u{2019}t be read because it is missing."),
            (Ok(r#"{"uuid":"x"}"#), "Failed: The data couldn\u{2019}t be read because it isn\u{2019}t in the correct format."),
        ];
        for (answer, message) in cases {
            let vault = Vault::with(Some("made-up"));
            let arc = Arc(None, RefCell::new(0));
            let mut f = Fetcher::new(&[("made-up", "/api/organizations", answer)]);
            let mut s = UsageService::new(&vault, temp_cache("fail"));
            run(&mut s, &mut f, &vault, &arc);
            assert_eq!(s.error_message.as_deref(), Some(message));
            assert_eq!(s.usage, None);
        }
    }

    #[test]
    fn a_usage_payload_with_none_of_the_checked_windows_is_schema_drift() {
        let vault = Vault::with(Some("made-up"));
        let arc = Arc(None, RefCell::new(0));
        let mut f = Fetcher::new(&[
            ("made-up", "/api/organizations", Ok(r#"[{"uuid":"o"}]"#)),
            ("made-up", "/api/organizations/o/usage", Ok(r#"{"seven_day_fable":{"utilization":1}}"#)),
        ]);
        let mut s = UsageService::new(&vault, temp_cache("drift"));
        run(&mut s, &mut f, &vault, &arc);
        assert_eq!(s.error_message.as_deref(), Some("Failed: claude.ai changed the usage response format"));
        // The discovered organization is kept.
        assert_eq!(s.org_uuid.as_deref(), Some("o"));
    }

    #[test]
    fn data_is_stale_after_half_an_hour_or_when_it_has_no_fetch_time() {
        let vault = Vault::with(None);
        let mut s = UsageService::new(&vault, temp_cache("stale"));
        assert!(!s.is_stale(0.0));
        s.usage = Some(usage_from(USAGE.as_bytes()).unwrap());
        assert!(s.is_stale(0.0));
        s.last_fetched = Some(1000.0);
        assert!(!s.is_stale(2800.0));
        assert!(s.is_stale(2800.5));
    }

    #[test]
    fn a_saved_cookie_is_trimmed_and_an_empty_one_clears_it() {
        let vault = Vault::with(Some("made-up"));
        save_cookie(&vault, "  made-up-pasted\n");
        assert_eq!(vault.cookie().as_deref(), Some("made-up-pasted"));
        save_cookie(&vault, " \t\n");
        assert_eq!(vault.cookie(), None);
        save_cookie(&vault, "x");
        delete_cookie(&vault);
        assert_eq!(vault.cookie(), None);
    }

    #[test]
    fn arcs_cookie_is_returned_untrimmed_though_saved_trimmed() {
        let vault = Vault::with(None);
        let arc = Arc(Some(" made-up "), RefCell::new(0));
        assert_eq!(adopt_arc_cookie(&vault, &arc, None).as_deref(), Some(" made-up "));
        assert_eq!(vault.cookie().as_deref(), Some("made-up"));
        assert_eq!(adopt_arc_cookie(&vault, &arc, Some(" made-up ")), None);
    }

    #[test]
    fn a_cookie_change_forgets_the_organization_and_refreshes() {
        let vault = Vault::with(Some("made-up"));
        let arc = Arc(None, RefCell::new(0));
        let mut f = Fetcher::new(&[("made-up", "/api/organizations", Ok("[]"))]);
        let mut s = UsageService::new(&vault, temp_cache("change"));
        s.org_uuid = Some("old".into());
        s.has_cookie = false;
        let now = || 0.0;
        s.cookie_did_change(&mut Effects { fetcher: &mut f, vault: &vault, arc: &arc, now: &now });
        assert!(s.has_cookie);
        assert_eq!(f.calls, [("made-up".into(), "/api/organizations".into())]);
        assert_eq!(s.org_uuid, None);
    }

    /// A fetcher that runs `during` before answering its first call, as
    /// the main thread would act while a poll's fetch is in flight.
    struct Interrupted<'a> {
        inner: Fetcher,
        during: Option<Box<dyn FnOnce() + 'a>>,
    }

    impl UsageFetcher for Interrupted<'_> {
        fn json(&mut self, path: &str, key: &str) -> Result<Vec<u8>, ClaudeWebError> {
            if let Some(f) = self.during.take() {
                f();
            }
            self.inner.json(path, key)
        }
    }

    #[test]
    fn a_cookie_removed_during_a_polls_fetch_shows_at_once_and_the_poll_does_not_undo_it() {
        let path = temp_cache("shared-change");
        let vault = Vault::with(Some("made-up-old"));
        let arc = Arc(None, RefCell::new(0));
        let mut start = UsageService::new(&vault, path.clone());
        start.org_uuid = Some("cached".into());
        let published = Mutex::new(start);
        let seen_at_removal = RefCell::new(None);
        let mut f = Interrupted {
            inner: Fetcher::new(&[("made-up-old", "/api/organizations/cached/usage", Ok(USAGE))]),
            during: Some(Box::new(|| {
                // The info popover's Remove, on the main thread.
                save_cookie(&vault, "");
                published.lock().unwrap().cookie_changed(&vault);
                *seen_at_removal.borrow_mut() = Some(published.lock().unwrap().has_cookie);
            })),
        };
        let now = || 1_780_000_000.0;
        refresh_shared(&published, &mut Effects { fetcher: &mut f, vault: &vault, arc: &arc, now: &now }, &|| {});
        assert_eq!(*seen_at_removal.borrow(), Some(false), "the row changes before the poll ends");
        let p = published.lock().unwrap();
        assert!(!p.has_cookie, "the poll's copy, taken before the removal, does not restore the cookie row");
        assert_eq!(p.org_uuid, None, "the forgotten organization stays forgotten");
        assert!(p.usage.is_some() && !p.is_loading && p.error_message.is_none());
        drop(p);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap());
    }

    #[test]
    fn with_no_cookie_the_shared_refresh_never_shows_the_spinner() {
        let vault = Vault::with(None);
        let arc = Arc(None, RefCell::new(0));
        let published = Mutex::new(UsageService::new(&vault, temp_cache("shared-none")));
        let shown = RefCell::new(vec![]);
        let notify = || shown.borrow_mut().push(published.lock().unwrap().is_loading);
        let now = || 0.0;
        let mut f = Fetcher::new(&[]);
        refresh_shared(&published, &mut Effects { fetcher: &mut f, vault: &vault, arc: &arc, now: &now }, &notify);
        assert_eq!(*shown.borrow(), [false], "one change published, without the spinner");
        assert_eq!(published.lock().unwrap().error_message.as_deref(), Some(NO_COOKIE));
        assert!(f.calls.is_empty());
    }

    #[test]
    fn with_a_cookie_the_spinner_shows_after_the_lookup_and_goes_when_the_fetch_ends() {
        let path = temp_cache("shared-spin");
        let vault = Vault::with(Some("made-up"));
        let arc = Arc(None, RefCell::new(0));
        let published = Mutex::new(UsageService::new(&vault, path.clone()));
        let shown = RefCell::new(vec![]);
        let notify = || shown.borrow_mut().push(published.lock().unwrap().is_loading);
        let now = || 0.0;
        let mut f = Fetcher::new(&[
            ("made-up", "/api/organizations", Ok(r#"[{"uuid":"o"}]"#)),
            ("made-up", "/api/organizations/o/usage", Ok(USAGE)),
        ]);
        refresh_shared(&published, &mut Effects { fetcher: &mut f, vault: &vault, arc: &arc, now: &now }, &notify);
        assert_eq!(*shown.borrow(), [true, false]);
        let p = published.lock().unwrap();
        assert_eq!(p.org_uuid.as_deref(), Some("o"));
        assert!(p.usage.is_some() && p.has_cookie);
        drop(p);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap());
    }

    #[test]
    fn an_unreadable_cache_is_ignored() {
        let path = temp_cache("bad");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{").unwrap();
        let s = UsageService::new(&Vault::with(None), path.clone());
        assert_eq!((s.usage, s.org_uuid), (None, None));
        std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap()).unwrap();
    }
}

//! The header's usage meter's source (slice V3): `UsageService` polled
//! every five minutes through the hidden claude.ai web view, its cookie in
//! the secrets vault on the security tool and Arc's DevTools as the
//! fallback, as `UsageService.init`'s `startPolling` and AppState's
//! `SecretsVault.shared.unlock()` then `cookieDidChange()` do.
//!
//! The fetch blocks (the web view answers on the main thread), so each runs
//! on a thread of its own on a copy of the service, and only what it changed
//! is written back when done; the badge reads the published service at once
//! and never waits on a fetch. One fetch at a time: a second waits on the
//! first. A cookie change is published at once, before its refresh.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::claude_web::ClaudeWebFetcher;
use super::defaults::UserDefaults;
use super::main_thread;
use crate::account::arc_cookie::DevTools;
use crate::account::secrets_vault::{Keychain, SecretsVault, SecurityToolKeychain};
use crate::account::security_tool::{Read, SystemSecurity, Write};
use crate::account::usage_service::{
    cache_path_under, refresh_shared, save_cookie, Effects, UsageService, POLL_INTERVAL,
};
use crate::header::usage::UsageSnapshot;

pub struct PlatformUsage {
    /// `SecretsVault.shared`: locked until [`PlatformUsage::unlock_then_reread`].
    vault: SecretsVault,
    published: Mutex<UsageService>,
    fetching: Mutex<ClaudeWebFetcher>,
    /// Run on the main thread after each change to what the badge shows.
    changed: Arc<dyn Fn() + Send + Sync>,
}

impl PlatformUsage {
    pub fn new(changed: Arc<dyn Fn() + Send + Sync>) -> Arc<Self> {
        let vault = SecretsVault::new(
            Box::new(SecurityToolKeychain(SystemSecurity::default())),
            Box::new(UserDefaults::standard()),
        );
        let home = crate::procs::home_dir();
        let service = UsageService::new(&vault, cache_path_under(std::path::Path::new(&home)));
        Arc::new(Self {
            vault,
            published: Mutex::new(service),
            fetching: Mutex::new(ClaudeWebFetcher::default()),
            changed,
        })
    }

    /// The usage as the last poll cached it, for `--render`: the Keychain
    /// is never asked, so no Touch ID prompt shows, and claude.ai is never
    /// reached. A cache means a fetch with a cookie succeeded, so the badge
    /// is drawn with one.
    pub fn from_cache() -> Arc<Self> {
        struct NoKeychain;
        impl Keychain for NoKeychain {
            fn read(&self, _: &str, _: &str, _: Duration) -> Read {
                Read::Busy
            }
            fn save(&self, _: &str, _: &str, _: &[u8], _: Duration) -> Write {
                Write::Refused
            }
            fn delete(&self, _: &str, _: &str, _: Duration) -> bool {
                false
            }
        }
        let vault = SecretsVault::new(Box::new(NoKeychain), Box::new(UserDefaults::standard()));
        let home = crate::procs::home_dir();
        let mut service = UsageService::new(&vault, cache_path_under(std::path::Path::new(&home)));
        service.has_cookie = service.usage.is_some();
        Arc::new(Self {
            vault,
            published: Mutex::new(service),
            fetching: Mutex::new(ClaudeWebFetcher::default()),
            changed: Arc::new(|| {}),
        })
    }

    /// What the badge shows now.
    pub fn snapshot(&self) -> UsageSnapshot {
        UsageSnapshot::of(&self.published.lock().unwrap_or_else(|p| p.into_inner()), crate::vault::now())
    }

    /// `startPolling`: a refresh now, then one every five minutes while the
    /// service lives.
    pub fn start_polling(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            let Some(me) = weak.upgrade() else { break };
            me.fetch();
            drop(me);
            std::thread::sleep(POLL_INTERVAL);
        });
    }

    /// The popover's refresh button: `Task { await usageService.refresh() }`.
    pub fn refresh_now(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || me.fetch());
    }

    /// `await SecretsVault.shared.unlock(); usageService.cookieDidChange()`,
    /// off the main thread.
    pub fn unlock_then_reread(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            me.vault.unlock();
            me.cookie_did_change();
        });
    }

    /// The info popover's cookie field: `saveCookie` or, for an empty field,
    /// `deleteCookie`, then `cookieDidChange()`. Only what the user typed is
    /// written; nothing here reads a cookie back for display.
    pub fn set_cookie(self: &Arc<Self>, typed: &str) {
        // `saveCookie` clears the cookie for an empty field, as Swift's
        // `deleteCookie` would.
        save_cookie(&self.vault, typed);
        self.cookie_did_change();
    }

    /// `cookieDidChange()`: the cookie row and the badge follow the vault at
    /// once, published before the refresh (its `Task`) is started, so a
    /// poll's fetch in flight does not hold them back.
    fn cookie_did_change(self: &Arc<Self>) {
        self.published.lock().unwrap_or_else(|p| p.into_inner()).cookie_changed(&self.vault);
        self.notify();
        let me = self.clone();
        std::thread::spawn(move || me.fetch());
    }

    /// One refresh, one at a time: [`refresh_shared`] publishes its start
    /// and then what its fetch changed.
    fn fetch(&self) {
        let mut fetcher = self.fetching.lock().unwrap_or_else(|p| p.into_inner());
        let arc = DevTools::default();
        let now = crate::vault::now;
        let mut fx = Effects { fetcher: &mut *fetcher, vault: &self.vault, arc: &arc, now: &now };
        refresh_shared(&self.published, &mut fx, &|| self.notify());
    }

    fn notify(&self) {
        let changed = self.changed.clone();
        main_thread::post(Box::new(move || changed()));
    }
}

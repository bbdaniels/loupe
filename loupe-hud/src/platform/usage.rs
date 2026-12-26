//! The header's usage meter's source (slice V3): `UsageService` polled
//! every five minutes through the hidden claude.ai web view, its cookie in
//! the secrets vault on the security tool and Arc's DevTools as the
//! fallback, as `UsageService.init`'s `startPolling` and AppState's
//! `SecretsVault.shared.unlock()` then `cookieDidChange()` do.
//!
//! The fetch blocks (the web view answers on the main thread), so each runs
//! on a thread of its own on a copy of the service, swapped in when done;
//! the badge reads the published copy at once and never waits on a fetch.
//! One fetch at a time: a second waits on the first.

use std::sync::{Arc, Mutex};

use super::claude_web::ClaudeWebFetcher;
use super::defaults::UserDefaults;
use super::main_thread;
use crate::account::arc_cookie::DevTools;
use crate::account::secrets_vault::{SecretsVault, SecurityToolKeychain};
use crate::account::security_tool::SystemSecurity;
use crate::account::usage_service::{
    cache_path_under, save_cookie, Effects, UsageService, POLL_INTERVAL,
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
            me.fetch(false);
            drop(me);
            std::thread::sleep(POLL_INTERVAL);
        });
    }

    /// The popover's refresh button: `Task { await usageService.refresh() }`.
    pub fn refresh_now(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || me.fetch(false));
    }

    /// `await SecretsVault.shared.unlock(); usageService.cookieDidChange()`,
    /// off the main thread.
    pub fn unlock_then_reread(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            me.vault.unlock();
            me.fetch(true);
        });
    }

    /// The info popover's cookie field: `saveCookie` or, for an empty field,
    /// `deleteCookie`, then `cookieDidChange()`. Only what the user typed is
    /// written; nothing here reads a cookie back for display.
    pub fn set_cookie(self: &Arc<Self>, typed: &str) {
        // `saveCookie` clears the cookie for an empty field, as Swift's
        // `deleteCookie` would.
        save_cookie(&self.vault, typed);
        let me = self.clone();
        std::thread::spawn(move || me.fetch(true));
    }

    /// One refresh (or `cookieDidChange`) on a copy, published when done.
    fn fetch(&self, cookie_changed: bool) {
        let mut fetcher = self.fetching.lock().unwrap_or_else(|p| p.into_inner());
        let mut copy = {
            let mut published = self.published.lock().unwrap_or_else(|p| p.into_inner());
            published.is_loading = true;
            published.clone()
        };
        self.notify();
        let arc = DevTools::default();
        let now = crate::vault::now;
        let mut fx = Effects { fetcher: &mut *fetcher, vault: &self.vault, arc: &arc, now: &now };
        if cookie_changed {
            copy.cookie_did_change(&mut fx);
        } else {
            copy.refresh(&mut fx);
        }
        copy.is_loading = false;
        *self.published.lock().unwrap_or_else(|p| p.into_inner()) = copy;
        self.notify();
    }

    fn notify(&self) {
        let changed = self.changed.clone();
        main_thread::post(Box::new(move || changed()));
    }
}

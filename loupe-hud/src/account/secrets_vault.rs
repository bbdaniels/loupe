//! The secrets vault (helpers/LoupeHUD/Services/SecretsVault.swift): the
//! Anthropic key, the claude.ai cookie and the Substack cookie, held in
//! memory from one Keychain item read once at launch.
//!
//! - The item: generic password, service `com.claudehud.vault`, account
//!   `secrets`, read and written through `/usr/bin/security`
//!   ([`super::security_tool`]). Its data is the JSON
//!   `{"anthropicKey":..,"claudeAiCookie":..,"substackCookie":..}`, a nil
//!   secret left out.
//! - Unlocking reads it (300 s timeout, long enough to answer a keychain
//!   dialog). Not found gives empty secrets and an unlocked vault; a failure
//!   or a blob that does not decode leaves it locked.
//! - A write updates the memory copy, then saves the whole blob (60 s
//!   timeout) on the vault's own serial queue, in order. It is refused while
//!   the vault is locked: a blob built from nothing would erase the others.
//! - On the first unlock (UserDefaults `com.claudehud.vault.migrated.v1`
//!   unset) it copies the three older per-secret items into the vault and
//!   deletes them only when every read and the save succeeded.
//!
//! The Keychain is behind [`Keychain`], whose real implementation is the
//! security tool ([`SecurityToolKeychain`]); UserDefaults is behind the
//! [`Defaults`] trait of slice S3. The serial queue
//! "com.bbdaniels.loupe.hud.vault.io" is a thread of that name fed by a
//! channel. Swift's `unlock()` is async; here it blocks its caller until the
//! queue has run the unlock.
//!
//! The log lines (category SecretsVault) carry no secret.

use super::security_tool::{self, Read, SecurityRunner, Write};
use crate::log::{self, Level};
use crate::vault::access::Defaults;
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LOG_CATEGORY: &str = "SecretsVault";
const STAYS_LOCKED: &str = "Vault stays locked: Keychain load failed";

/// Kept through the renames to Loupe (2026-11-08) and LoupeHUD (2026-11-20):
/// the item is read by this literal name, never by the bundle id.
pub const SERVICE: &str = "com.claudehud.vault";
pub const ACCOUNT: &str = "secrets";
pub const MIGRATION_KEY: &str = "com.claudehud.vault.migrated.v1";
pub const QUEUE_LABEL: &str = "com.bbdaniels.loupe.hud.vault.io";
pub const READ_TIMEOUT: Duration = Duration::from_secs(300);
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

/// The older per-secret items, as (service, account), in the order of the
/// fields they fill: the Anthropic key, the claude.ai cookie, the Substack
/// cookie.
pub const LEGACY_ITEMS: [(&str, &str); 3] = [
    ("com.claudehud.api-key", "anthropic"),
    ("com.claudehud.claudeai", "sessionKey"),
    ("com.claudehud.substack", "substack.sid"),
];

/// The secrets, as the item's JSON holds them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secrets {
    #[serde(rename = "anthropicKey", default, skip_serializing_if = "Option::is_none")]
    pub anthropic_key: Option<String>,
    #[serde(rename = "claudeAiCookie", default, skip_serializing_if = "Option::is_none")]
    pub claude_ai_cookie: Option<String>,
    #[serde(rename = "substackCookie", default, skip_serializing_if = "Option::is_none")]
    pub substack_cookie: Option<String>,
}

/// One secret of the three (Swift's key paths).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    AnthropicKey,
    ClaudeAiCookie,
    SubstackCookie,
}

impl Secrets {
    pub fn get(&self, key: Key) -> Option<&String> {
        match key {
            Key::AnthropicKey => self.anthropic_key.as_ref(),
            Key::ClaudeAiCookie => self.claude_ai_cookie.as_ref(),
            Key::SubstackCookie => self.substack_cookie.as_ref(),
        }
    }

    pub fn set(&mut self, key: Key, value: Option<String>) {
        match key {
            Key::AnthropicKey => self.anthropic_key = value,
            Key::ClaudeAiCookie => self.claude_ai_cookie = value,
            Key::SubstackCookie => self.substack_cookie = value,
        }
    }

    /// `JSONEncoder().encode`: the fields in their declared order, a nil one
    /// left out, "/" written as "\/" as Foundation writes it.
    pub fn encoded(&self) -> Vec<u8> {
        serde_json::to_string(self).unwrap_or_default().replace('/', "\\/").into_bytes()
    }

    /// `JSONDecoder().decode`: an object whose three keys are each a string,
    /// null or missing; other keys are ignored. Anything else does not
    /// decode.
    pub fn decode(data: &[u8]) -> Option<Secrets> {
        let data = crate::procs::json_decoder_input(data)?;
        // Through a Value first: serde's derive would also take an array
        // as the struct's fields in order, which JSONDecoder does not.
        let v: serde_json::Value = serde_json::from_slice(&data).ok()?;
        if !v.is_object() {
            return None;
        }
        serde_json::from_value(v).ok()
    }
}

/// The Keychain calls the vault makes, each blocking up to its timeout.
pub trait Keychain: Send + Sync {
    fn read(&self, service: &str, account: &str, timeout: Duration) -> Read;
    fn save(&self, service: &str, account: &str, secret: &[u8], timeout: Duration) -> Write;
    fn delete(&self, service: &str, account: &str, timeout: Duration) -> bool;
}

/// The real Keychain: the security tool.
pub struct SecurityToolKeychain<R: SecurityRunner>(pub R);

impl<R: SecurityRunner> Keychain for SecurityToolKeychain<R> {
    fn read(&self, service: &str, account: &str, timeout: Duration) -> Read {
        security_tool::read(&self.0, service, account, timeout)
    }
    fn save(&self, service: &str, account: &str, secret: &[u8], timeout: Duration) -> Write {
        security_tool::save(&self.0, service, account, secret, timeout)
    }
    fn delete(&self, service: &str, account: &str, timeout: Duration) -> bool {
        security_tool::delete(&self.0, service, account, timeout)
    }
}

struct Inner {
    cached: Mutex<Option<Secrets>>,
    keychain: Box<dyn Keychain>,
    defaults: Mutex<Box<dyn Defaults + Send>>,
}

type Job = Box<dyn FnOnce(&Inner) + Send>;

/// The vault. Swift keeps one (`SecretsVault.shared`); so should the app.
pub struct SecretsVault {
    inner: Arc<Inner>,
    io: Mutex<mpsc::Sender<Job>>,
}

impl SecretsVault {
    pub fn new(keychain: Box<dyn Keychain>, defaults: Box<dyn Defaults + Send>) -> Self {
        let inner = Arc::new(Inner { cached: Mutex::new(None), keychain, defaults: Mutex::new(defaults) });
        let (tx, rx) = mpsc::channel::<Job>();
        let worker = Arc::clone(&inner);
        std::thread::Builder::new()
            .name(QUEUE_LABEL.to_string())
            .spawn(move || {
                for job in rx {
                    job(&worker);
                }
            })
            .expect("the vault's queue thread starts");
        Self { inner, io: Mutex::new(tx) }
    }

    /// True after an unlock has completed.
    pub fn is_unlocked(&self) -> bool {
        self.inner.is_unlocked()
    }

    /// A cached secret; None while the vault is locked or the secret unset.
    pub fn read(&self, key: Key) -> Option<String> {
        lock(&self.inner.cached).as_ref()?.get(key).cloned()
    }

    /// Sets a secret and saves the blob in the background. Refused (and
    /// nothing changes) while the vault is locked. Returns whether it was
    /// taken; Swift's returns nothing and logs the refusal.
    pub fn write(&self, key: Key, value: Option<String>) -> bool {
        let snapshot = {
            let mut cached = lock(&self.inner.cached);
            let Some(s) = cached.as_mut() else {
                log::error(LOG_CATEGORY, "Write refused: vault is locked");
                return false;
            };
            s.set(key, value);
            s.clone()
        };
        self.enqueue(Box::new(move |inner| {
            inner.persist(&snapshot);
        }));
        true
    }

    /// Unlocks the vault by reading its item on the vault's queue, after
    /// every write queued before it; on the first run, migrates the legacy
    /// items. Blocks until done.
    pub fn unlock(&self) {
        if self.is_unlocked() {
            return;
        }
        self.run_and_wait(Inner::unlock_now);
    }

    /// Waits until every job queued so far has run.
    pub fn wait_idle(&self) {
        self.run_and_wait(|_| {});
    }

    fn run_and_wait(&self, f: impl FnOnce(&Inner) + Send + 'static) {
        let (done_tx, done_rx) = mpsc::channel();
        self.enqueue(Box::new(move |inner| {
            f(inner);
            let _ = done_tx.send(());
        }));
        let _ = done_rx.recv();
    }

    fn enqueue(&self, job: Job) {
        let _ = lock(&self.io).send(job);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn is_unlocked(&self) -> bool {
        lock(&self.cached).is_some()
    }

    /// Kept from Swift: while the migration flag is unset, the unlock never
    /// reads the vault item. It builds the secrets from the legacy items
    /// alone and saves them over the item, so a vault item that exists while
    /// the flag is missing (UserDefaults reset, say) is replaced by what the
    /// legacy items hold, often nothing. And when the migration does not
    /// finish, the vault is still unlocked with the legacy secrets, and the
    /// next launch migrates again.
    fn unlock_now(&self) {
        if self.is_unlocked() {
            return;
        }
        let migrated = lock(&self.defaults).bool(MIGRATION_KEY);
        if !migrated {
            log::notice(LOG_CATEGORY, "[SecretsVault] Running one-time migration from legacy keychain items");
            let (legacy, read_failed) = self.load_legacy_secrets();
            *lock(&self.cached) = Some(legacy.clone());
            let persisted = self.persist(&legacy);
            if persisted && !read_failed {
                self.delete_legacy_items();
                lock(&self.defaults).set_bool(MIGRATION_KEY, true);
                log::notice(LOG_CATEGORY, "[SecretsVault] Migration complete — legacy items deleted");
            } else {
                log::notice(
                    LOG_CATEGORY,
                    &format!("[SecretsVault] Migration incomplete (persisted={persisted}, readFailed={read_failed}) — legacy items kept"),
                );
            }
            return;
        }
        match self.keychain.read(SERVICE, ACCOUNT, READ_TIMEOUT) {
            Read::Found(data) => {
                if let Some(secrets) = Secrets::decode(&data) {
                    *lock(&self.cached) = Some(secrets);
                    return;
                }
                // An undecodable blob: stay locked so no write can replace it.
                log::notice(LOG_CATEGORY, "[SecretsVault] Vault blob did not decode");
                log::error(LOG_CATEGORY, STAYS_LOCKED);
            }
            Read::NotFound => *lock(&self.cached) = Some(Secrets::default()),
            // A refused or unanswered dialog or a keychain error: stay
            // locked so no write can replace the stored secrets.
            other @ (Read::Failed(_) | Read::TimedOut | Read::Busy) => {
                log::notice(LOG_CATEGORY, &format!("[SecretsVault] Vault load failed: {other:?}"));
                log::error(LOG_CATEGORY, STAYS_LOCKED);
            }
        }
    }

    /// Saves the whole blob; true once the item holds it.
    fn persist(&self, secrets: &Secrets) -> bool {
        let result = self.keychain.save(SERVICE, ACCOUNT, &secrets.encoded(), WRITE_TIMEOUT);
        if result != Write::Saved {
            log::notice(LOG_CATEGORY, &format!("[SecretsVault] Vault item not saved: {result:?}"));
            return false;
        }
        log::notice(LOG_CATEGORY, "[SecretsVault] Vault item saved successfully");
        true
    }

    /// The legacy secrets, and whether any item that exists could not be
    /// read. A missing item is not a failure. Kept from Swift: an item whose
    /// bytes are not UTF-8 gives no secret and is not a failure either, so
    /// it is deleted with the others.
    fn load_legacy_secrets(&self) -> (Secrets, bool) {
        let mut read_failed = false;
        let mut read_legacy = |(service, account): (&str, &str)| match self.keychain.read(service, account, READ_TIMEOUT) {
            Read::NotFound => None,
            Read::Found(data) => String::from_utf8(data).ok(),
            other @ (Read::Failed(_) | Read::TimedOut | Read::Busy) => {
                log::private(LOG_CATEGORY, Level::Warning, &format!("Legacy item {service}/{account} unreadable: {other:?}"));
                read_failed = true;
                None
            }
        };
        let secrets = Secrets {
            anthropic_key: read_legacy(LEGACY_ITEMS[0]),
            claude_ai_cookie: read_legacy(LEGACY_ITEMS[1]),
            substack_cookie: read_legacy(LEGACY_ITEMS[2]),
        };
        (secrets, read_failed)
    }

    fn delete_legacy_items(&self) {
        for (service, account) in LEGACY_ITEMS {
            self.keychain.delete(service, account, WRITE_TIMEOUT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::access::MemoryDefaults;
    use std::collections::BTreeMap;

    /// An in-memory Keychain; an item can be made to fail its reads.
    #[derive(Default)]
    struct FakeKeychain {
        items: Mutex<BTreeMap<(String, String), Vec<u8>>>,
        failing: Mutex<Vec<(String, String)>>,
        refuse_saves: bool,
        log: Mutex<Vec<String>>,
    }

    impl FakeKeychain {
        fn with(items: &[((&str, &str), &[u8])]) -> Arc<Self> {
            let k = Self::default();
            for ((s, a), v) in items {
                k.items.lock().unwrap().insert((s.to_string(), a.to_string()), v.to_vec());
            }
            Arc::new(k)
        }
        fn item(&self, s: &str, a: &str) -> Option<Vec<u8>> {
            self.items.lock().unwrap().get(&(s.into(), a.into())).cloned()
        }
    }

    impl Keychain for Arc<FakeKeychain> {
        fn read(&self, s: &str, a: &str, _: Duration) -> Read {
            self.log.lock().unwrap().push(format!("read {s}/{a}"));
            if self.failing.lock().unwrap().contains(&(s.into(), a.into())) {
                return Read::Failed(128);
            }
            self.item(s, a).map(Read::Found).unwrap_or(Read::NotFound)
        }
        fn save(&self, s: &str, a: &str, secret: &[u8], _: Duration) -> Write {
            self.log.lock().unwrap().push(format!("save {s}/{a}"));
            if self.refuse_saves {
                return Write::Failed(51);
            }
            self.items.lock().unwrap().insert((s.into(), a.into()), secret.to_vec());
            Write::Saved
        }
        fn delete(&self, s: &str, a: &str, _: Duration) -> bool {
            self.log.lock().unwrap().push(format!("delete {s}/{a}"));
            self.items.lock().unwrap().remove(&(s.into(), a.into()));
            true
        }
    }

    fn migrated() -> Box<MemoryDefaults> {
        let mut d = MemoryDefaults::default();
        d.set_bool(MIGRATION_KEY, true);
        Box::new(d)
    }

    #[test]
    fn the_blob_is_json_with_unset_secrets_left_out() {
        let s = Secrets { claude_ai_cookie: Some("made-up/cookie".into()), ..Default::default() };
        assert_eq!(String::from_utf8(s.encoded()).unwrap(), r#"{"claudeAiCookie":"made-up\/cookie"}"#);
        let all = Secrets {
            anthropic_key: Some("k".into()),
            claude_ai_cookie: Some("c".into()),
            substack_cookie: Some("s".into()),
        };
        assert_eq!(String::from_utf8(all.encoded()).unwrap(), r#"{"anthropicKey":"k","claudeAiCookie":"c","substackCookie":"s"}"#);
        assert_eq!(Secrets::decode(&all.encoded()), Some(all));
        assert_eq!(Secrets::decode(br#"{"anthropicKey":null,"other":1}"#), Some(Secrets::default()));
        assert_eq!(Secrets::decode(br#"{"anthropicKey":5}"#), None);
        assert_eq!(Secrets::decode(b"[]"), None);
    }

    #[test]
    fn a_locked_vault_reads_nothing_and_refuses_writes() {
        let k = FakeKeychain::with(&[]);
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), migrated());
        assert!(!vault.is_unlocked());
        assert_eq!(vault.read(Key::ClaudeAiCookie), None);
        assert!(!vault.write(Key::ClaudeAiCookie, Some("made-up".into())));
        vault.wait_idle();
        assert!(k.log.lock().unwrap().is_empty());
    }

    #[test]
    fn a_missing_item_unlocks_an_empty_vault_and_writes_save_the_whole_blob() {
        let k = FakeKeychain::with(&[]);
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), migrated());
        vault.unlock();
        assert!(vault.is_unlocked());
        assert!(vault.write(Key::AnthropicKey, Some("made-up-key".into())));
        assert!(vault.write(Key::ClaudeAiCookie, Some("made-up-cookie".into())));
        assert_eq!(vault.read(Key::AnthropicKey).as_deref(), Some("made-up-key"));
        vault.wait_idle();
        let stored = Secrets::decode(&k.item(SERVICE, ACCOUNT).unwrap()).unwrap();
        assert_eq!(stored.anthropic_key.as_deref(), Some("made-up-key"));
        assert_eq!(stored.claude_ai_cookie.as_deref(), Some("made-up-cookie"));
        assert_eq!(*k.log.lock().unwrap(), ["read com.claudehud.vault/secrets", "save com.claudehud.vault/secrets", "save com.claudehud.vault/secrets"]);
    }

    #[test]
    fn a_stored_blob_is_read_once_and_a_second_unlock_does_nothing() {
        let blob = br#"{"substackCookie":"made-up-sid"}"#;
        let k = FakeKeychain::with(&[((SERVICE, ACCOUNT), blob)]);
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), migrated());
        vault.unlock();
        vault.unlock();
        assert_eq!(vault.read(Key::SubstackCookie).as_deref(), Some("made-up-sid"));
        assert_eq!(k.log.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_read_or_an_undecodable_blob_leaves_the_vault_locked() {
        let k = FakeKeychain::with(&[((SERVICE, ACCOUNT), b"{}")]);
        k.failing.lock().unwrap().push((SERVICE.into(), ACCOUNT.into()));
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), migrated());
        vault.unlock();
        assert!(!vault.is_unlocked());

        let bad = FakeKeychain::with(&[((SERVICE, ACCOUNT), b"not json")]);
        let vault = SecretsVault::new(Box::new(Arc::clone(&bad)), migrated());
        vault.unlock();
        assert!(!vault.is_unlocked());
        assert!(!vault.write(Key::AnthropicKey, None));
    }

    #[test]
    fn the_first_unlock_moves_the_legacy_items_into_the_vault_and_deletes_them() {
        let k = FakeKeychain::with(&[
            (("com.claudehud.api-key", "anthropic"), b"made-up-key"),
            (("com.claudehud.substack", "substack.sid"), b"made-up-sid"),
        ]);
        let defaults: Arc<Mutex<MemoryDefaults>> = Arc::default();
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), Box::new(SharedDefaults(Arc::clone(&defaults))));
        vault.unlock();
        assert_eq!(vault.read(Key::AnthropicKey).as_deref(), Some("made-up-key"));
        assert_eq!(vault.read(Key::ClaudeAiCookie), None);
        assert_eq!(vault.read(Key::SubstackCookie).as_deref(), Some("made-up-sid"));
        assert_eq!(
            k.item(SERVICE, ACCOUNT).unwrap(),
            br#"{"anthropicKey":"made-up-key","substackCookie":"made-up-sid"}"#
        );
        assert_eq!(k.item("com.claudehud.api-key", "anthropic"), None);
        assert_eq!(k.item("com.claudehud.substack", "substack.sid"), None);
        assert!(defaults.lock().unwrap().bool(MIGRATION_KEY));
        assert_eq!(
            *k.log.lock().unwrap(),
            [
                "read com.claudehud.api-key/anthropic",
                "read com.claudehud.claudeai/sessionKey",
                "read com.claudehud.substack/substack.sid",
                "save com.claudehud.vault/secrets",
                "delete com.claudehud.api-key/anthropic",
                "delete com.claudehud.claudeai/sessionKey",
                "delete com.claudehud.substack/substack.sid",
            ]
        );
    }

    #[test]
    fn a_legacy_item_that_cannot_be_read_keeps_them_all_and_the_flag_unset() {
        let k = FakeKeychain::with(&[(("com.claudehud.claudeai", "sessionKey"), b"made-up")]);
        k.failing.lock().unwrap().push(("com.claudehud.api-key".into(), "anthropic".into()));
        let defaults: Arc<Mutex<MemoryDefaults>> = Arc::default();
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), Box::new(SharedDefaults(Arc::clone(&defaults))));
        vault.unlock();
        // Unlocked all the same, with what could be read (kept from Swift).
        assert!(vault.is_unlocked());
        assert_eq!(vault.read(Key::ClaudeAiCookie).as_deref(), Some("made-up"));
        assert!(k.item("com.claudehud.claudeai", "sessionKey").is_some());
        assert!(!defaults.lock().unwrap().bool(MIGRATION_KEY));
        assert!(!k.log.lock().unwrap().iter().any(|l| l.starts_with("delete")));
    }

    #[test]
    fn a_migration_whose_save_fails_keeps_the_legacy_items() {
        let mut k = FakeKeychain::default();
        k.refuse_saves = true;
        k.items.lock().unwrap().insert(("com.claudehud.api-key".into(), "anthropic".into()), b"made-up".to_vec());
        let k = Arc::new(k);
        let defaults: Arc<Mutex<MemoryDefaults>> = Arc::default();
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), Box::new(SharedDefaults(Arc::clone(&defaults))));
        vault.unlock();
        assert!(k.item("com.claudehud.api-key", "anthropic").is_some());
        assert!(!defaults.lock().unwrap().bool(MIGRATION_KEY));
    }

    #[test]
    fn an_unmigrated_vault_is_overwritten_by_the_legacy_items_as_in_swift() {
        let k = FakeKeychain::with(&[((SERVICE, ACCOUNT), br#"{"anthropicKey":"made-up-key"}"#)]);
        let vault = SecretsVault::new(Box::new(Arc::clone(&k)), Box::new(MemoryDefaults::default()));
        vault.unlock();
        assert_eq!(vault.read(Key::AnthropicKey), None);
        assert_eq!(k.item(SERVICE, ACCOUNT).unwrap(), b"{}");
    }

    /// Defaults the test can look at after the vault took its box.
    struct SharedDefaults(Arc<Mutex<MemoryDefaults>>);

    impl Defaults for SharedDefaults {
        fn bool(&self, key: &str) -> bool {
            self.0.lock().unwrap().bool(key)
        }
        fn bool_object(&self, key: &str) -> Option<bool> {
            self.0.lock().unwrap().bool_object(key)
        }
        fn set_bool(&mut self, key: &str, value: bool) {
            self.0.lock().unwrap().set_bool(key, value)
        }
        fn data(&self, key: &str) -> Option<Vec<u8>> {
            self.0.lock().unwrap().data(key)
        }
        fn set_data(&mut self, key: &str, value: Vec<u8>) {
            self.0.lock().unwrap().set_data(key, value)
        }
        fn string(&self, key: &str) -> Option<String> {
            self.0.lock().unwrap().string(key)
        }
        fn set_string(&mut self, key: &str, value: &str) {
            self.0.lock().unwrap().set_string(key, value)
        }
        fn remove(&mut self, key: &str) {
            self.0.lock().unwrap().remove(key)
        }
    }
}

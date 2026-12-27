//! Which vault to open and through what: the access decision
//! (VaultAccess.swift), the saved vaults (Models/VaultSettings.swift), the
//! choice of vault at launch and after a removal (VaultManager.swift), and
//! the note tree's model and string helpers (Models/NoteFile.swift).
//!
//! UserDefaults is behind the `Defaults` trait; `MemoryDefaults` is the
//! in-memory store the tests use. The real store (UserDefaults through
//! objc2) belongs to the macOS panel, and so do the open panel and the
//! security-scoped bookmarks, which only macOS can make or resolve. So the
//! parity row "Vault selection and bookmarks" (VaultManager's selectVault,
//! switchToVault and removeVault: the open panel, resolving, starting and
//! re-creating the bookmark, writing `obsidian.lastUsedVaultId`) is not
//! ported here; only the decisions it rests on are.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

// MARK: - The access decision

/// What resolving the stored bookmark produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bookmark {
    None,
    Failed,
    Resolved { path: String, is_stale: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The folder to open, or None when the saved path does not exist.
    pub path: Option<String>,
    /// Start security-scoped access on the resolved bookmark URL.
    pub use_bookmark_scope: bool,
    /// Re-create the bookmark from `path` so stale data heals itself.
    pub refresh_bookmark: bool,
}

impl Decision {
    pub const MISSING: Decision = Decision { path: None, use_bookmark_scope: false, refresh_bookmark: false };
}

/// The saved `path` is the source of truth; the bookmark is only an access
/// aid, so a bookmark that is missing, stale, unresolvable or pointing at
/// another folder never blocks a vault whose path exists.
pub fn decide(saved_path: &str, path_exists: bool, bookmark: &Bookmark) -> Decision {
    if !path_exists {
        return Decision::MISSING;
    }
    if let Bookmark::Resolved { path, is_stale: false } = bookmark {
        if standardized(path) == standardized(saved_path) {
            return Decision { path: Some(saved_path.to_string()), use_bookmark_scope: true, refresh_bookmark: false };
        }
    }
    Decision { path: Some(saved_path.to_string()), use_bookmark_scope: false, refresh_bookmark: true }
}

/// `URL(fileURLWithPath:).standardizedFileURL.path`: a relative path (and
/// the empty path) made absolute against the current directory first, as
/// Foundation does; then empty and "." components dropped, ".." removing
/// the one before it, no trailing "/". Foundation keeps a ".." that climbs
/// above the root; that is not reproduced (it stops at "/"). When the
/// current directory cannot be read, a relative path stays relative.
pub(crate) fn standardized(path: &str) -> String {
    let absolute;
    let path = if path.starts_with('/') {
        path
    } else {
        match std::env::current_dir() {
            Ok(d) => {
                absolute = format!("{}/{path}", d.to_string_lossy());
                absolute.as_str()
            }
            Err(_) => path,
        }
    };
    let mut parts: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(c),
        }
    }
    let joined = parts.join("/");
    if path.starts_with('/') { format!("/{joined}") } else { joined }
}

// MARK: - UserDefaults

/// The subset of UserDefaults the vault settings use, and the secrets
/// vault's migration flag (`bool(forKey:)`, slice S6).
pub trait Defaults {
    /// `bool(forKey:)`: false when the key is unset.
    fn bool(&self, key: &str) -> bool;
    /// `object(forKey:) as? Bool`: None when the key is unset or holds no
    /// Boolean, so a caller can default an absent key to true (slice S7's
    /// `hideOtherMenuBarItems` and `coverRequireAuth`).
    fn bool_object(&self, key: &str) -> Option<bool>;
    fn set_bool(&mut self, key: &str, value: bool);
    fn data(&self, key: &str) -> Option<Vec<u8>>;
    fn set_data(&mut self, key: &str, value: Vec<u8>);
    fn string(&self, key: &str) -> Option<String>;
    fn set_string(&mut self, key: &str, value: &str);
    fn remove(&mut self, key: &str);
}

/// An in-memory `Defaults`. A key holds data, a string or a Boolean, as
/// UserDefaults does; reading one kind where another is stored gives None.
/// (UserDefaults would convert a string to data; nothing here stores one
/// kind and reads another.)
#[derive(Debug, Default, Clone)]
pub struct MemoryDefaults {
    bools: HashMap<String, bool>,
    data: HashMap<String, Vec<u8>>,
    strings: HashMap<String, String>,
}

impl Defaults for MemoryDefaults {
    fn bool(&self, key: &str) -> bool {
        self.bools.get(key).copied().unwrap_or(false)
    }
    fn bool_object(&self, key: &str) -> Option<bool> {
        self.bools.get(key).copied()
    }
    fn set_bool(&mut self, key: &str, value: bool) {
        self.data.remove(key);
        self.strings.remove(key);
        self.bools.insert(key.to_string(), value);
    }
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        self.data.get(key).cloned()
    }
    fn set_data(&mut self, key: &str, value: Vec<u8>) {
        self.bools.remove(key);
        self.strings.remove(key);
        self.data.insert(key.to_string(), value);
    }
    fn string(&self, key: &str) -> Option<String> {
        self.strings.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: &str) {
        self.bools.remove(key);
        self.data.remove(key);
        self.strings.insert(key.to_string(), value.to_string());
    }
    fn remove(&mut self, key: &str) {
        self.bools.remove(key);
        self.data.remove(key);
        self.strings.remove(key);
    }
}

pub const SAVED_VAULTS_KEY: &str = "obsidian.savedVaults";
pub const LAST_USED_VAULT_KEY: &str = "obsidian.lastUsedVaultId";

/// The key of a vault's bookmark, `obsidian.vaultBookmark_<UUID>`.
pub fn bookmark_key(id: &str) -> String {
    format!("obsidian.vaultBookmark_{id}")
}

// MARK: - Saved vaults

/// One saved vault. Encoded as Swift's JSONEncoder wrote it: `id` the UUID's
/// uppercase string, `_bookmarkData` base64 (and left out when nil, as
/// `encodeIfPresent` does for an optional). Equal when the ids are.
/// The id is a UUID, as Swift's `let id: UUID` is: decoding rejects one that
/// `UUID(uuidString:)` would not take, which makes the whole list
/// undecodable, and keeps an accepted one in uppercase, so the bookmark key,
/// the replace by id and equality compare UUID values, as Swift's do.
/// JSONEncoder also wrote every "/" as "\/"; serde_json does not, which
/// changes the bytes stored but not what either side decodes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultSettings {
    #[serde(deserialize_with = "uuid_string")]
    id: String,
    pub path: String,
    pub name: String,
    #[serde(rename = "_bookmarkData", default, skip_serializing_if = "Option::is_none", with = "base64_opt")]
    bookmark_data: Option<Vec<u8>>,
}

impl PartialEq for VaultSettings {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

/// Decodes a UUID string as Foundation's `UUID` does: the 8-4-4-4-12 hex
/// form in either case, kept as `uuidString` gives it, in uppercase.
fn uuid_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if is_uuid(&s) { Ok(s.to_ascii_uppercase()) } else { Err(serde::de::Error::custom("invalid UUID string")) }
}

impl VaultSettings {
    /// The vault's id, the UUID's uppercase string.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// A new vault with a fresh random id.
    pub fn new(path: &str, name: &str) -> Self {
        VaultSettings { id: new_uuid(), path: path.to_string(), name: name.to_string(), bookmark_data: None }
    }

    /// The bookmark carried in the settings, else the one stored under the
    /// vault's own key.
    pub fn bookmark_data(&self, defaults: &dyn Defaults) -> Option<Vec<u8>> {
        self.bookmark_data.clone().or_else(|| defaults.data(&bookmark_key(&self.id)))
    }

    /// Sets the bookmark here and under the vault's key; None removes both.
    pub fn set_bookmark_data(&mut self, value: Option<Vec<u8>>, defaults: &mut dyn Defaults) {
        self.bookmark_data = value.clone();
        match value {
            Some(data) => defaults.set_data(&bookmark_key(&self.id), data),
            None => defaults.remove(&bookmark_key(&self.id)),
        }
    }

    /// Every saved vault; an absent or undecodable list is empty.
    pub fn load_from_defaults(defaults: &dyn Defaults) -> Vec<VaultSettings> {
        defaults
            .data(SAVED_VAULTS_KEY)
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default()
    }

    /// Replaces the saved vault with this id, or appends this one.
    pub fn save_to_defaults(&self, defaults: &mut dyn Defaults) {
        let mut vaults = Self::load_from_defaults(defaults);
        match vaults.iter().position(|v| v.id == self.id) {
            Some(i) => vaults[i] = self.clone(),
            None => vaults.push(self.clone()),
        }
        store(&vaults, defaults);
    }
}

/// Writes the list under `obsidian.savedVaults` (VaultManager.removeVault
/// writes it the same way).
pub fn store(vaults: &[VaultSettings], defaults: &mut dyn Defaults) {
    if let Ok(data) = serde_json::to_vec(vaults) {
        defaults.set_data(SAVED_VAULTS_KEY, data);
    }
}

/// `UUID().uuidString`: a random (version 4) UUID in uppercase. Reads
/// /dev/urandom; where it cannot, falls back to the clock and the process
/// id, which is unique enough for a list of vaults.
pub fn new_uuid() -> String {
    use std::io::Read;
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_ok();
    if !ok {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        b[..8].copy_from_slice(&(t as u64).to_le_bytes());
        b[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02X}")).collect();
    format!("{}-{}-{}-{}-{}", h[..4].concat(), h[4..6].concat(), h[6..8].concat(), h[8..10].concat(), h[10..].concat())
}

/// `UUID(uuidString:)`'s check: 8-4-4-4-12 hex digits, either case.
pub fn is_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.bytes().all(|c| c.is_ascii_hexdigit()))
}

/// The vault to open at launch (`loadVaultSettings`): the last used one
/// when its id parses and is still saved, else the first saved.
/// `UUID(uuidString:)` accepts either case and the ids compare as UUIDs, so
/// the match ignores case.
pub fn launch_choice<'a>(saved: &'a [VaultSettings], last_used_id: Option<&str>) -> Option<&'a VaultSettings> {
    if let Some(id) = last_used_id.filter(|id| is_uuid(id)) {
        if let Some(v) = saved.iter().find(|v| v.id.eq_ignore_ascii_case(id)) {
            return Some(v);
        }
    }
    saved.first()
}

/// The vault the app opens at launch, as `loadVaultSettings` then
/// `switchToVault` settle it: the launch choice, kept only when its saved
/// path is a folder that exists (the path is the source of truth, so no
/// bookmark is needed to decide). None when nothing is saved or the folder
/// is gone, which leaves the app with no vault, as Swift does.
pub fn current_vault_path(defaults: &dyn Defaults, is_dir: impl Fn(&str) -> bool) -> Option<String> {
    let saved = VaultSettings::load_from_defaults(defaults);
    let last_used = defaults.string(LAST_USED_VAULT_KEY);
    let chosen = launch_choice(&saved, last_used.as_deref())?;
    decide(&chosen.path, is_dir(&chosen.path), &Bookmark::None).path
}

/// The log line for a vault that is saved but whose folder is gone, when
/// [`current_vault_path`] finds none at launch.
pub fn log_missing_vault(defaults: &dyn Defaults) {
    let saved = VaultSettings::load_from_defaults(defaults);
    if let Some(v) = launch_choice(&saved, defaults.string(LAST_USED_VAULT_KEY).as_deref()) {
        let line = format!("Vault folder does not exist: {} ({})", v.path, v.name);
        crate::log::private("VaultManager", crate::log::Level::Error, &line);
    }
}

/// After removing `removed` from the saved list (`removeVault`): the vault
/// to switch to when the removed one was current, the first remaining one;
/// None means there is no vault left, or nothing to switch.
pub fn after_removal<'a>(remaining: &'a [VaultSettings], removed_was_current: bool) -> Option<&'a VaultSettings> {
    if removed_was_current { remaining.first() } else { None }
}

pub(crate) mod base64_opt {
    use serde::{Deserialize, Deserializer, Serializer};

    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(data: &[u8]) -> String {
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |acc, (i, &b)| acc | (b as u32) << (16 - 8 * i));
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    /// Foundation's default `Data` decoding is strict base64: padded, no
    /// line breaks.
    pub fn decode(s: &str) -> Option<Vec<u8>> {
        let b = s.as_bytes();
        if b.len() % 4 != 0 {
            return None;
        }
        let val = |c: u8| ALPHABET.iter().position(|&a| a == c).map(|p| p as u32);
        let mut out = Vec::with_capacity(b.len() / 4 * 3);
        for (ci, chunk) in b.chunks(4).enumerate() {
            let last = ci == b.len() / 4 - 1;
            let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
            if pad > 2 || (pad > 0 && !last) {
                return None;
            }
            let mut n = 0u32;
            for (i, &c) in chunk.iter().enumerate() {
                let v = if i >= 4 - pad { 0 } else { val(c)? };
                n |= v << (18 - 6 * i);
            }
            let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            out.extend_from_slice(&bytes[..3 - pad]);
        }
        Some(out)
    }

    pub fn serialize<S: Serializer>(v: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(d) => s.serialize_str(&encode(d)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        match s {
            None => Ok(None),
            Some(s) => decode(&s).map(Some).ok_or_else(|| serde::de::Error::custom("invalid base64")),
        }
    }
}

// MARK: - Note files

/// One file or folder of the vault's note tree. Swift gives each a fresh
/// UUID and compares by it, so two notes are never equal unless they are the
/// same value; here a process-wide counter stands in for the UUID.
#[derive(Debug, Clone)]
pub struct NoteFile {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub relative_path: String,
    pub is_directory: bool,
    pub modification_date: Option<f64>,
    pub children: Option<Vec<NoteFile>>,
}

impl PartialEq for NoteFile {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl NoteFile {
    pub fn new(
        name: &str,
        path: &str,
        relative_path: &str,
        is_directory: bool,
        modification_date: Option<f64>,
        children: Option<Vec<NoteFile>>,
    ) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NoteFile {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            name: name.to_string(),
            path: path.to_string(),
            relative_path: relative_path.to_string(),
            is_directory,
            modification_date,
            children,
        }
    }

    /// The most recent modification date among this file and its subtree.
    pub fn latest_modification(&self) -> Option<f64> {
        match &self.children {
            Some(children) => self
                .modification_date
                .into_iter()
                .chain(children.iter().filter_map(|c| c.latest_modification()))
                .reduce(f64::max),
            None => self.modification_date,
        }
    }
}

/// `containsAllTerms`: every term is a substring (a multi-word AND search).
/// Swift's `contains` compares Characters: whole grapheme clusters, equal
/// when canonically equivalent. So a bare "e" does not match inside "e"
/// plus a combining accent, and "é" typed precomposed matches it written
/// as "e" and U+0301. Each cluster is put in NFC and the clusters compared.
/// (The Swift helper defines this but nothing calls it.)
pub fn contains_all_terms(s: &str, terms: &[&str]) -> bool {
    terms.iter().all(|t| crate::procs::swift_contains(s, t))
}

/// `encodedForObsidianURL`: drop one leading "/", percent-encode each
/// segment with `.urlQueryAllowed`, and join the segments with "%2F".
pub fn encoded_for_obsidian_url(path: &str) -> String {
    let path = path.strip_prefix('/').unwrap_or(path);
    path.split('/').map(percent_encode_query).collect::<Vec<_>>().join("%2F")
}

/// `addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed)`: ASCII
/// letters, digits and `!$&'()*+,-./:;=?@_~` pass; every other UTF-8 byte
/// becomes %XX in uppercase hex.
pub(crate) fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"!$&'()*+,-./:;=?@_~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: &str = "/Users/me/Projects/obsidian";

    fn d(path: Option<&str>, scope: bool, refresh: bool) -> Decision {
        Decision { path: path.map(str::to_string), use_bookmark_scope: scope, refresh_bookmark: refresh }
    }

    // VaultAccessTests

    #[test]
    fn a_matching_fresh_bookmark_uses_its_scope() {
        let got = decide(SAVED, true, &Bookmark::Resolved { path: format!("{SAVED}/"), is_stale: false });
        assert_eq!(got, d(Some(SAVED), true, false));
    }

    #[test]
    fn a_bookmark_elsewhere_loses_to_the_path() {
        let got = decide(SAVED, true, &Bookmark::Resolved { path: "/Users/me/Documents/Obsidian".into(), is_stale: false });
        assert_eq!(got, d(Some(SAVED), false, true));
    }

    #[test]
    fn a_stale_bookmark_falls_back_to_the_path() {
        let got = decide(SAVED, true, &Bookmark::Resolved { path: SAVED.into(), is_stale: true });
        assert_eq!(got, d(Some(SAVED), false, true));
    }

    #[test]
    fn an_unresolvable_bookmark_falls_back_to_the_path() {
        assert_eq!(decide(SAVED, true, &Bookmark::Failed), d(Some(SAVED), false, true));
    }

    #[test]
    fn no_bookmark_uses_the_path_and_creates_one() {
        assert_eq!(decide(SAVED, true, &Bookmark::None), d(Some(SAVED), false, true));
    }

    #[test]
    fn a_missing_path_fails_even_with_a_good_bookmark() {
        let got = decide(SAVED, false, &Bookmark::Resolved { path: SAVED.into(), is_stale: false });
        assert_eq!(got, Decision::MISSING);
    }

    // Beyond the Swift tests.

    #[test]
    fn standardizing_drops_dots_and_trailing_slashes() {
        assert_eq!(standardized("/a/./b/../c/"), "/a/c");
        assert_eq!(standardized("/a//b"), "/a/b");
        assert_eq!(standardized("/"), "/");
        let here = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        assert_eq!(standardized("a/./b/.."), format!("{here}/a"), "a relative path is made absolute, as Foundation does");
        assert_eq!(standardized(""), standardized(&here));
    }

    #[test]
    fn saved_vaults_round_trip_and_saving_replaces_by_id() {
        let mut defaults = MemoryDefaults::default();
        assert!(VaultSettings::load_from_defaults(&defaults).is_empty());
        let mut a = VaultSettings::new("/v/a", "a");
        a.set_bookmark_data(Some(vec![1, 2, 3, 250]), &mut defaults);
        a.save_to_defaults(&mut defaults);
        let b = VaultSettings::new("/v/b", "b");
        b.save_to_defaults(&mut defaults);
        let renamed = VaultSettings { name: "A".into(), ..a.clone() };
        renamed.save_to_defaults(&mut defaults);
        let loaded = VaultSettings::load_from_defaults(&defaults);
        assert_eq!(loaded.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["A", "b"]);
        assert_eq!(loaded[0].bookmark_data(&defaults), Some(vec![1, 2, 3, 250]));
        // b carries none of its own, so its key is read, and it has none.
        assert_eq!(loaded[1].bookmark_data(&defaults), None);
        let mut a2 = loaded[0].clone();
        a2.set_bookmark_data(None, &mut defaults);
        assert_eq!(defaults.data(&bookmark_key(&a.id)), None);
    }

    #[test]
    fn saved_vaults_read_the_json_swift_wrote() {
        let json = r#"[{"id":"3F2504E0-4F89-11D3-9A0C-0305E82C3301","path":"/Users/me/Projects/obsidian","name":"obsidian","_bookmarkData":"AAEC/w=="},{"id":"6BA7B810-9DAD-11D1-80B4-00C04FD430C8","path":"/x","name":"x"}]"#;
        let mut defaults = MemoryDefaults::default();
        defaults.set_data(SAVED_VAULTS_KEY, json.as_bytes().to_vec());
        let v = VaultSettings::load_from_defaults(&defaults);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].bookmark_data(&defaults), Some(vec![0, 1, 2, 255]));
        assert_eq!(v[1].bookmark_data(&defaults), None);
        let out = String::from_utf8(serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(out.contains(r#""_bookmarkData":"AAEC/w==""#));
        defaults.set_data(SAVED_VAULTS_KEY, b"not json".to_vec());
        assert!(VaultSettings::load_from_defaults(&defaults).is_empty());
    }

    #[test]
    fn a_saved_vault_id_is_a_uuid_value() {
        let mut defaults = MemoryDefaults::default();
        // One id that is no UUID makes the list undecodable, as JSONDecoder
        // throws and loadFromDefaults gives no vaults.
        let bad = r#"[{"id":"3F2504E0-4F89-11D3-9A0C-0305E82C3301","path":"/a","name":"a"},{"id":"vault-2","path":"/b","name":"b"}]"#;
        defaults.set_data(SAVED_VAULTS_KEY, bad.as_bytes().to_vec());
        assert!(VaultSettings::load_from_defaults(&defaults).is_empty());
        // A lowercase id is the same UUID: read in uppercase, so its bookmark
        // key and a save by the uppercase id find it.
        let lower = r#"[{"id":"3f2504e0-4f89-11d3-9a0c-0305e82c3301","path":"/a","name":"a"}]"#;
        defaults.set_data(SAVED_VAULTS_KEY, lower.as_bytes().to_vec());
        defaults.set_data("obsidian.vaultBookmark_3F2504E0-4F89-11D3-9A0C-0305E82C3301", vec![7]);
        let v = VaultSettings::load_from_defaults(&defaults);
        assert_eq!(v[0].id(), "3F2504E0-4F89-11D3-9A0C-0305E82C3301");
        assert_eq!(v[0].bookmark_data(&defaults), Some(vec![7]));
        VaultSettings { name: "renamed".into(), ..v[0].clone() }.save_to_defaults(&mut defaults);
        let after = VaultSettings::load_from_defaults(&defaults);
        assert_eq!(after.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["renamed"]);
        let out = String::from_utf8(defaults.data(SAVED_VAULTS_KEY).unwrap()).unwrap();
        assert!(out.contains(r#""id":"3F2504E0-4F89-11D3-9A0C-0305E82C3301""#), "{out}");
    }

    #[test]
    fn base64_matches_foundation_for_every_padding() {
        for (raw, enc) in [(&b""[..], ""), (b"f", "Zg=="), (b"fo", "Zm8="), (b"foo", "Zm9v"), (b"foob", "Zm9vYg==")] {
            assert_eq!(base64_opt::encode(raw), enc);
            assert_eq!(base64_opt::decode(enc).as_deref(), Some(raw));
        }
        assert_eq!(base64_opt::decode("Zg="), None);
        assert_eq!(base64_opt::decode("Zg==Zg=="), None);
    }

    #[test]
    fn a_new_uuid_is_uppercase_version_4() {
        let id = new_uuid();
        assert!(is_uuid(&id), "{id}");
        assert_eq!(id, id.to_uppercase());
        assert_eq!(&id[14..15], "4");
        assert_ne!(new_uuid(), id);
    }

    #[test]
    fn launch_opens_the_last_used_vault_else_the_first() {
        let a = VaultSettings::new("/a", "a");
        let b = VaultSettings::new("/b", "b");
        let saved = vec![a.clone(), b.clone()];
        assert_eq!(launch_choice(&saved, Some(&b.id.to_lowercase())).map(|v| v.name.as_str()), Some("b"));
        assert_eq!(launch_choice(&saved, Some("not-a-uuid")).map(|v| v.name.as_str()), Some("a"));
        assert_eq!(launch_choice(&saved, Some(&new_uuid())).map(|v| v.name.as_str()), Some("a"));
        assert_eq!(launch_choice(&[], Some(&a.id)), None);
        assert_eq!(after_removal(&saved[1..], true).map(|v| v.name.as_str()), Some("b"));
        assert_eq!(after_removal(&saved[1..], false), None);
    }

    #[test]
    fn the_current_vault_is_the_launch_choice_when_its_folder_exists() {
        let mut defaults = MemoryDefaults::default();
        assert_eq!(current_vault_path(&defaults, |_| true), None);
        let a = VaultSettings::new("/vaults/a", "a");
        let b = VaultSettings::new("/vaults/b", "b");
        a.save_to_defaults(&mut defaults);
        b.save_to_defaults(&mut defaults);
        assert_eq!(current_vault_path(&defaults, |_| true).as_deref(), Some("/vaults/a"));
        defaults.set_string(LAST_USED_VAULT_KEY, b.id());
        assert_eq!(current_vault_path(&defaults, |_| true).as_deref(), Some("/vaults/b"));
        // The chosen folder is gone: no vault, not a fall back to another.
        assert_eq!(current_vault_path(&defaults, |p| p != "/vaults/b"), None);
    }

    #[test]
    fn the_latest_modification_covers_the_subtree() {
        let leaf = NoteFile::new("a.md", "/v/d/a.md", "d/a.md", false, Some(5.0), None);
        let empty = NoteFile::new("e", "/v/d/e", "d/e", true, None, Some(vec![]));
        let dir = NoteFile::new("d", "/v/d", "d", true, Some(3.0), Some(vec![leaf.clone(), empty.clone()]));
        assert_eq!(dir.latest_modification(), Some(5.0));
        assert_eq!(empty.latest_modification(), None);
        assert_eq!(leaf.latest_modification(), Some(5.0));
        assert_ne!(leaf, NoteFile::new("a.md", "/v/d/a.md", "d/a.md", false, Some(5.0), None));
        assert_eq!(leaf, leaf.clone());
    }

    #[test]
    fn obsidian_urls_encode_each_segment_and_the_slashes() {
        assert_eq!(encoded_for_obsidian_url("/Loupe/Tasks.md"), "Loupe%2FTasks.md");
        assert_eq!(encoded_for_obsidian_url("Daily Notes/2026-12-25.md"), "Daily%20Notes%2F2026-12-25.md");
        assert_eq!(encoded_for_obsidian_url("a#b/c%d/é"), "a%23b%2Fc%25d%2F%C3%A9");
        assert!(contains_all_terms("loupe hud tasks", &["hud", "loupe"]));
        assert!(!contains_all_terms("loupe hud tasks", &["hud", "vault"]));
        assert!(contains_all_terms("anything", &[]));
    }

    #[test]
    fn terms_match_whole_characters_up_to_canonical_equivalence() {
        assert!(!contains_all_terms("cafe\u{301}", &["cafe"]));
        assert!(contains_all_terms("cafe\u{301} notes", &["caf\u{e9}", "notes"]));
        assert!(contains_all_terms("caf\u{e9}", &["e\u{301}"]));
        assert!(!contains_all_terms("caf\u{e9}", &["e"]));
    }
}

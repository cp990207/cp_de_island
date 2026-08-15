//! `providers.json`: the monitored provider instances (API keys). Supports
//! multiple instances of the same provider type (e.g. two GLM accounts),
//! distinguished by a stable instance id.
//!
//! DeepSeek instances additionally carry platform-account credentials: the
//! account identifier (phone/email), the password (方案 A, optional — token
//! pasting stores no password) and the usage token minted by login or pasted
//! by hand (方案 B). A pure-API-key DeepSeek instance (all three None) keeps
//! working exactly as before — balance only.

use super::{data_path, read_json, write_json};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

fn providers_file() -> std::path::PathBuf {
    data_path("providers.json")
}

/// One monitored provider instance. Multiple entries with the same `provider`
/// are allowed (e.g. two GLM accounts) — they differ by `id`, which is stable
/// across renames and used as the key for balance_data / balance_errors.
#[derive(Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MonitorEntry {
    /// Stable instance id, e.g. "glm-mon-1". Unique within the file.
    pub id: String,
    /// Provider type name, e.g. "GLM". Maps to a `Provider` impl in balance.
    pub provider: String,
    /// The API key for this instance. DeepSeek new instances are allowed to
    /// have an empty key (the platform account replaces it).
    pub key: String,
    /// DeepSeek account identifier (phone / email) for the platform login.
    #[serde(default)]
    pub account_user: Option<String>,
    /// DeepSeek password (方案 A). Token-pasted instances leave this None.
    #[serde(default)]
    pub account_pass: Option<String>,
    /// DeepSeek usage token: minted by login or pasted manually (方案 B).
    #[serde(default)]
    pub usage_token: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct ProvidersFile {
    /// New schema: a flat list of monitor instances (allows duplicates of the
    /// same provider type). Written on every save.
    #[serde(default)]
    monitors: Vec<MonitorEntry>,
    /// Legacy schema (`{api_keys: {GLM: key}}`). Read-only — only used to
    /// migrate old files on first load. Never written back; once monitors is
    /// populated this stays empty on disk.
    #[serde(default)]
    api_keys: HashMap<String, String>,
}

/// Only the new schema is ever written: the legacy api_keys field is dropped
/// entirely so re-migration can't double up on next load.
#[derive(Serialize)]
struct OutFile {
    monitors: Vec<MonitorEntry>,
}

fn write_providers_file(monitors: &[MonitorEntry]) {
    write_json(
        &providers_file(),
        &OutFile {
            monitors: monitors.to_vec(),
        },
    );
}

/// Load all monitor instances. If the file still uses the legacy
/// `{api_keys:{...}}` schema (and has no `monitors` yet), migrate each old
/// entry to `{provider}-mon-1`, persist the new schema, and return it. So the
/// caller always gets the list form and the file is upgraded transparently.
pub fn load_monitors() -> Vec<MonitorEntry> {
    let f: ProvidersFile = read_json(&providers_file());
    if !f.monitors.is_empty() {
        return f.monitors;
    }
    // Legacy migration: turn the old name→key map into one monitor each.
    if f.api_keys.is_empty() {
        return Vec::new();
    }
    let migrated: Vec<MonitorEntry> = f
        .api_keys
        .iter()
        .map(|(provider, key)| MonitorEntry {
            id: format!("{}-mon-1", provider.to_lowercase()),
            provider: provider.clone(),
            key: key.clone(),
            ..Default::default()
        })
        .collect();
    write_providers_file(&migrated);
    migrated
}

/// Build the next instance id for `provider`, e.g. "glm-mon-2" when a
/// "glm-mon-1" already exists. Ids are lowercase and 1-indexed.
fn next_monitor_id(provider: &str, existing: &[MonitorEntry]) -> String {
    let prefix = format!("{}-mon-", provider.to_lowercase());
    let max_n = existing
        .iter()
        .filter_map(|m| {
            if m.id.starts_with(&prefix) {
                m.id[prefix.len()..].parse::<u32>().ok()
            } else {
                None
            }
        })
        .max()
        .unwrap_or(0);
    format!("{}{}", prefix, max_n + 1)
}

/// Append a new monitor instance for `provider` with `key`, persist, and
/// return the newly assigned id. Always appends (never dedupes) — adding a
/// second GLM is intentional.
pub fn save_monitor(provider: &str, key: &str) -> String {
    let mut monitors = load_monitors();
    let id = next_monitor_id(provider, &monitors);
    monitors.push(MonitorEntry {
        id: id.clone(),
        provider: provider.to_string(),
        key: key.to_string(),
        ..Default::default()
    });
    write_providers_file(&monitors);
    id
}

/// Append a new DeepSeek platform-account instance: `user` is the account,
/// `pass` the password when the secret was a password (方案 A), and `token`
/// the usage token either way (fresh from login, or the pasted secret).
pub fn save_account_monitor(provider: &str, user: &str, pass: Option<&str>, token: &str) -> String {
    let mut monitors = load_monitors();
    let id = next_monitor_id(provider, &monitors);
    monitors.push(MonitorEntry {
        id: id.clone(),
        provider: provider.to_string(),
        key: String::new(),
        account_user: Some(user.to_string()),
        account_pass: pass.map(|p| p.to_string()),
        usage_token: Some(token.to_string()),
    });
    write_providers_file(&monitors);
    id
}

/// Update the account credentials of an existing instance (card-level
/// "登录并保存"). Returns false when the instance no longer exists.
pub fn update_account(id: &str, user: &str, pass: Option<&str>, token: Option<&str>) -> bool {
    let mut monitors = load_monitors();
    let Some(m) = monitors.iter_mut().find(|m| m.id == id) else {
        return false;
    };
    m.account_user = Some(user.to_string());
    m.account_pass = pass.map(|p| p.to_string());
    m.usage_token = token.map(|t| t.to_string());
    write_providers_file(&monitors);
    true
}

/// Write back a freshly minted usage token after login (or re-login).
pub fn update_usage_token(id: &str, token: &str) {
    let mut monitors = load_monitors();
    let Some(m) = monitors.iter_mut().find(|m| m.id == id) else {
        return;
    };
    m.usage_token = Some(token.to_string());
    write_providers_file(&monitors);
}

/// Drop the account credentials of an instance, keeping the API key. The
/// caller also deletes the usage cache (`deepseek_usage::delete_cached`).
pub fn clear_account(id: &str) {
    let mut monitors = load_monitors();
    let Some(m) = monitors.iter_mut().find(|m| m.id == id) else {
        return;
    };
    m.account_user = None;
    m.account_pass = None;
    m.usage_token = None;
    write_providers_file(&monitors);
}

/// Remove the monitor instance with `id`. No-op if it isn't present or the
/// file is missing.
pub fn remove_monitor(id: &str) {
    let mut monitors = load_monitors();
    let before = monitors.len();
    monitors.retain(|m| m.id != id);
    if monitors.len() != before {
        write_providers_file(&monitors);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_schema_loads_with_empty_account_fields() {
        let json = r#"{"monitors":[{"id":"ds-mon-1","provider":"DeepSeek","key":"sk-abc"}]}"#;
        let f: ProvidersFile = serde_json::from_str(json).unwrap();
        let m = &f.monitors[0];
        assert_eq!(m.id, "ds-mon-1");
        assert_eq!(m.key, "sk-abc");
        assert!(m.account_user.is_none() && m.account_pass.is_none() && m.usage_token.is_none());
    }

    #[test]
    fn new_schema_roundtrips() {
        let m = MonitorEntry {
            id: "ds-mon-2".into(),
            provider: "DeepSeek".into(),
            key: String::new(),
            account_user: Some("18012347313".into()),
            account_pass: Some("secret".into()),
            usage_token: Some("tok".into()),
        };
        let json = serde_json::to_string(&m).unwrap();
        let back: MonitorEntry = serde_json::from_str(&json).unwrap();
        // Field-by-field (no Debug derive on MonitorEntry: it holds the
        // plaintext account password).
        assert_eq!(back.id, m.id);
        assert_eq!(back.provider, m.provider);
        assert_eq!(back.key, m.key);
        assert_eq!(back.account_user, m.account_user);
        assert_eq!(back.account_pass, m.account_pass);
        assert_eq!(back.usage_token, m.usage_token);
    }

    /// `update_usage_token` / `clear_account` must only touch the target
    /// instance. APPDATA is pointed at a scratch dir so real user data is
    /// never touched (edition-2024 note: env mutation is unsafe).
    #[test]
    fn account_ops_touch_only_target_instance() {
        let _guard = crate::storage::ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "memo-pill-monitors-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        unsafe { std::env::set_var("APPDATA", &dir) };

        let a = save_monitor("Kimi", "k1");
        let b = save_account_monitor("DeepSeek", "18012347313", Some("pass"), "tok1");
        assert_eq!(save_account_monitor("DeepSeek", "u2", None, "tok2").starts_with("deepseek-mon-"), true);

        update_usage_token(&b, "tok3");
        let monitors = load_monitors();
        assert_eq!(monitors.len(), 3);
        let m = monitors.iter().find(|m| m.id == b).unwrap();
        assert_eq!(m.usage_token.as_deref(), Some("tok3"));
        assert_eq!(m.account_pass.as_deref(), Some("pass"));
        // The API-key instance and the token-only instance are untouched.
        assert_eq!(
            monitors.iter().find(|m| m.id == a).unwrap().usage_token,
            None
        );
        assert_eq!(
            monitors
                .iter()
                .find(|m| m.id != a && m.id != b)
                .unwrap()
                .usage_token
                .as_deref(),
            Some("tok2")
        );

        clear_account(&b);
        let monitors = load_monitors();
        let m = monitors.iter().find(|m| m.id == b).unwrap();
        assert_eq!(m.account_user, None);
        assert_eq!(m.account_pass, None);
        assert_eq!(m.usage_token, None);
        assert_eq!(m.key, ""); // API key untouched
        assert_eq!(monitors.iter().find(|m| m.id == a).unwrap().key, "k1");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

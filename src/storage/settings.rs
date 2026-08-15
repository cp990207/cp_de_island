//! `settings.json`: window placement, kept separate from the memos file so
//! the memos rewrite cycle never has to know about it. Also carries the
//! persistent DeepSeek `device_id` fingerprint (generated once, reused for
//! every platform login on this machine).

use super::{data_path, write_json};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default)]
struct SettingsFile {
    #[serde(default)]
    window_x: i32,
    #[serde(default)]
    window_y: i32,
    /// Persistent random fingerprint sent as `device_id` to the DeepSeek
    /// platform login. 16 random bytes, base64 — created on first need.
    #[serde(default)]
    device_id: Option<String>,
}

fn settings_file() -> std::path::PathBuf {
    data_path("settings.json")
}

fn load_settings() -> SettingsFile {
    std::fs::read_to_string(settings_file())
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

/// `(0, 0)` is never a meaningful saved position, so a fresh file (e.g. one
/// created for `device_id` only) falls back to `None` instead of pinning the
/// window to the top-left corner.
pub fn load_window_pos() -> Option<(i32, i32)> {
    let s = load_settings();
    if s.window_x != 0 || s.window_y != 0 {
        Some((s.window_x, s.window_y))
    } else {
        None
    }
}

/// Save window position without clobbering `device_id` (or anything else).
pub fn save_window_pos(x: i32, y: i32) {
    let mut s = load_settings();
    s.window_x = x;
    s.window_y = y;
    write_json(&settings_file(), &s);
}

/// The device fingerprint for DeepSeek logins: read, or generate + persist
/// on first use. The platform only validates the shape (16-byte base64), so
/// a plain random base64 blob suffices.
pub fn get_or_create_device_id() -> String {
    let mut s = load_settings();
    if let Some(id) = &s.device_id {
        if !id.is_empty() {
            return id.clone();
        }
    }
    let id = base64_encode(uuid::Uuid::new_v4().as_bytes());
    s.device_id = Some(id.clone());
    write_json(&settings_file(), &s);
    id
}

/// Minimal base64 encoder (std only) — the crate doesn't pull a base64
/// dependency just for one 16-byte fingerprint.
fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes_16_random_bytes() {
        let raw: [u8; 16] = [0; 16];
        let s = base64_encode(&raw);
        assert_eq!(s.len(), 24);
        assert!(s.ends_with("=="));
        // Standard base64 of 16 zero bytes.
        assert_eq!(s, "AAAAAAAAAAAAAAAAAAAAAA==");
    }

    #[test]
    fn device_id_is_stable_and_roundtrips() {
        let _guard = crate::storage::ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "memo-pill-settings-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        unsafe { std::env::set_var("APPDATA", &dir) };
        let first = get_or_create_device_id();
        let second = get_or_create_device_id();
        assert_eq!(first, second);
        assert_eq!(first.len(), 24);
        // Saving the window position must not wipe the device id.
        save_window_pos(120, 340);
        assert_eq!(get_or_create_device_id(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub const MAX_KEYS_PER_SCRIPT: usize = 500;
pub const MAX_STORE_BYTES: usize = 1024 * 1024;
pub const MAX_SCRIPT_ID_LEN: usize = 64;

fn is_windows_reserved_name(id: &str) -> bool {
    let upper = id.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Strictly validates a script ID for safe filesystem storage naming.
///
/// Allows only ASCII `[a-zA-Z0-9_-]`, non-empty, up to 64 characters, and rejects
/// Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`).
pub fn sanitize_script_id(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_SCRIPT_ID_LEN {
        return None;
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    if is_windows_reserved_name(raw) {
        return None;
    }
    Some(raw.to_string())
}

/// Manages isolated per-script JSON key/value stores at `<scripts_dir>/.storage/<safe_id>.json`.
#[derive(Debug)]
pub struct ScriptStorage {
    storage_dir: PathBuf,
    stores: HashMap<String, BTreeMap<String, Value>>,
}

impl ScriptStorage {
    pub fn new(scripts_dir: &Path) -> Self {
        Self {
            storage_dir: scripts_dir.join(".storage"),
            stores: HashMap::new(),
        }
    }

    fn store_path(&self, safe_id: &str) -> PathBuf {
        self.storage_dir.join(format!("{safe_id}.json"))
    }

    fn read_store_from_disk(&self, safe_id: &str) -> Result<BTreeMap<String, Value>, String> {
        let path = self.store_path(safe_id);
        match fs::read(&path) {
            Ok(bytes) => {
                if bytes.len() > MAX_STORE_BYTES {
                    return Err(format!(
                        "Storage file for '{safe_id}' exceeds {MAX_STORE_BYTES} byte limit"
                    ));
                }
                serde_json::from_slice(&bytes)
                    .map_err(|e| format!("Failed to parse storage for '{safe_id}': {e}"))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(format!("Failed to read storage for '{safe_id}': {e}")),
        }
    }

    /// Loads a script's store from disk into the in-memory cache.
    pub fn load_script_store(&mut self, script_id: &str) -> Result<(), String> {
        let safe_id =
            sanitize_script_id(script_id).ok_or_else(|| format!("Invalid script ID: {script_id}"))?;
        let map = self.read_store_from_disk(&safe_id)?;
        self.stores.insert(safe_id, map);
        Ok(())
    }

    /// Drops cached in-memory stores for scripts that are no longer active/enabled.
    pub fn retain_scripts(&mut self, active_ids: &std::collections::HashSet<&str>) {
        self.stores.retain(|id, _| active_ids.contains(id.as_str()));
        if self.stores.capacity() > 64 && self.stores.capacity() > self.stores.len() * 4 {
            self.stores.shrink_to_fit();
        }
    }

    pub fn get(&self, script_id: &str, key: &str) -> Option<Value> {
        let safe_id = sanitize_script_id(script_id)?;
        if let Some(map) = self.stores.get(&safe_id) {
            return map.get(key).cloned();
        }
        self.read_store_from_disk(&safe_id)
            .ok()
            .and_then(|mut map| map.remove(key))
    }

    pub fn set(&mut self, script_id: &str, key: &str, value: Value) -> Result<(), String> {
        let safe_id =
            sanitize_script_id(script_id).ok_or_else(|| format!("Invalid script ID: {script_id}"))?;
        if !self.stores.contains_key(&safe_id) {
            let loaded = self.read_store_from_disk(&safe_id)?;
            self.stores.insert(safe_id.clone(), loaded);
        }

        let map = self
            .stores
            .get(&safe_id)
            .expect("store was just loaded or present");
        if !map.contains_key(key) && map.len() >= MAX_KEYS_PER_SCRIPT {
            return Err(format!(
                "Storage key limit exceeded (max {MAX_KEYS_PER_SCRIPT} keys per script)"
            ));
        }

        let mut next = map.clone();
        next.insert(key.to_string(), value);
        let serialized = serde_json::to_vec(&next)
            .map_err(|e| format!("Failed to serialize storage for '{safe_id}': {e}"))?;
        if serialized.len() > MAX_STORE_BYTES {
            return Err(format!(
                "Storage size limit exceeded (max {MAX_STORE_BYTES} bytes per script)"
            ));
        }

        self.write_atomic(&safe_id, &serialized)?;
        self.stores.insert(safe_id, next);
        Ok(())
    }

    pub fn delete(&mut self, script_id: &str, key: &str) -> Result<bool, String> {
        let safe_id =
            sanitize_script_id(script_id).ok_or_else(|| format!("Invalid script ID: {script_id}"))?;
        if !self.stores.contains_key(&safe_id) {
            let loaded = self.read_store_from_disk(&safe_id)?;
            self.stores.insert(safe_id.clone(), loaded);
        }

        let map = self
            .stores
            .get(&safe_id)
            .expect("store was just loaded or present");
        if !map.contains_key(key) {
            return Ok(false);
        }

        let mut next = map.clone();
        next.remove(key);
        let serialized = serde_json::to_vec(&next)
            .map_err(|e| format!("Failed to serialize storage for '{safe_id}': {e}"))?;
        self.write_atomic(&safe_id, &serialized)?;
        self.stores.insert(safe_id, next);
        Ok(true)
    }

    pub fn keys(&self, script_id: &str) -> Vec<String> {
        let Some(safe_id) = sanitize_script_id(script_id) else {
            return Vec::new();
        };
        if let Some(map) = self.stores.get(&safe_id) {
            return map.keys().cloned().collect();
        }
        self.read_store_from_disk(&safe_id)
            .map(|map| map.into_keys().collect())
            .unwrap_or_default()
    }

    fn write_atomic(&self, safe_id: &str, bytes: &[u8]) -> Result<(), String> {
        fs::create_dir_all(&self.storage_dir)
            .map_err(|e| format!("Failed to create storage dir: {e}"))?;
        let target = self.store_path(safe_id);
        let tmp = self.storage_dir.join(format!("{safe_id}.json.tmp"));
        fs::write(&tmp, bytes).map_err(|e| format!("Failed to write temp storage file: {e}"))?;
        if let Err(e) = fs::rename(&tmp, &target) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("Failed to commit storage file: {e}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sc-scripts-storage-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_script_id_accepts_safe_and_rejects_unsafe() {
        assert_eq!(sanitize_script_id("my_script-1"), Some("my_script-1".to_string()));
        assert_eq!(sanitize_script_id("console"), Some("console".to_string()));
        assert_eq!(sanitize_script_id(&"a".repeat(64)).as_deref().map(str::len), Some(64));

        for bad in [
            "",
            "../evil",
            "a/b",
            "a\\b",
            "script.js",
            ".hidden",
            "has space",
            "bad:id",
            "CON",
            "con",
            "PRN",
            "aux",
            "NUL",
            "com1",
            "COM9",
            "lpt1",
            "LPT9",
        ] {
            assert_eq!(sanitize_script_id(bad), None, "expected reject: {bad}");
        }
        assert_eq!(sanitize_script_id(&"a".repeat(65)), None);
    }

    #[test]
    fn round_trip_persists_across_instances() {
        let dir = make_temp_dir("roundtrip");
        let mut storage = ScriptStorage::new(&dir);
        storage.load_script_store("demo").unwrap();
        storage
            .set("demo", "count", serde_json::json!(42))
            .unwrap();
        storage
            .set("demo", "meta", serde_json::json!({ "ok": true }))
            .unwrap();

        assert_eq!(storage.get("demo", "count"), Some(serde_json::json!(42)));
        assert_eq!(storage.keys("demo"), vec!["count", "meta"]);

        let mut reopened = ScriptStorage::new(&dir);
        assert_eq!(reopened.get("demo", "meta"), Some(serde_json::json!({ "ok": true })));
        assert_eq!(reopened.delete("demo", "count").unwrap(), true);
        assert_eq!(reopened.delete("demo", "count").unwrap(), false);
        assert_eq!(reopened.keys("demo"), vec!["meta"]);

        assert!(reopened.set("../escape", "k", Value::Bool(true)).is_err());
        assert!(reopened.delete("../escape", "k").is_err());
        assert_eq!(reopened.get("../escape", "k"), None);
        assert!(reopened.keys("../escape").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_key_limit_and_size_cap() {
        let dir = make_temp_dir("limits");
        let mut storage = ScriptStorage::new(&dir);

        for i in 0..MAX_KEYS_PER_SCRIPT {
            storage
                .set("quota", &format!("k{i:03}"), serde_json::json!(i))
                .unwrap();
        }
        // Updating an existing key at the cap is allowed.
        storage
            .set("quota", "k000", serde_json::json!("updated"))
            .unwrap();
        // Adding a 501st key fails.
        assert!(
            storage
                .set("quota", "overflow", serde_json::json!(1))
                .is_err()
        );
        assert_eq!(storage.keys("quota").len(), MAX_KEYS_PER_SCRIPT);

        let big = "x".repeat(MAX_STORE_BYTES + 10);
        assert!(
            storage
                .set("big", "payload", Value::String(big))
                .is_err()
        );
        assert_eq!(storage.get("big", "payload"), None);

        let _ = fs::remove_dir_all(&dir);
    }
}

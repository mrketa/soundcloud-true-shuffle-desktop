pub mod artwork;
pub mod db;

use std::path::{Path, PathBuf};

use thiserror::Error;

pub use artwork::ArtworkCache;
pub use db::{CachedClientMeta, Database};

pub const DEFAULT_ARTWORK_CACHE_MAX_BYTES: u64 = 150 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },
}

pub fn resolve_data_dir(exe_dir: Option<&Path>, local_data_dir: PathBuf) -> PathBuf {
    if let Some(dir) = exe_dir
        && (dir.join("portable.mode").exists() || dir.join("portable.txt").exists())
    {
        return dir.join("data");
    }
    local_data_dir.join("sc-desktop-player")
}

pub fn is_portable_mode() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .is_some_and(|dir| dir.join("portable.mode").exists() || dir.join("portable.txt").exists())
}

pub fn default_data_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let local_data = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    resolve_data_dir(exe_dir.as_deref(), local_data)
}

pub struct AppStorage {
    base_dir: PathBuf,
    pub db: Database,
    pub artwork: ArtworkCache,
}

impl AppStorage {
    pub fn open_at(base_dir: &Path, artwork_max_bytes: u64) -> Result<Self, StorageError> {
        std::fs::create_dir_all(base_dir)?;
        let db_path = base_dir.join("library.sqlite3");
        let artwork_dir = base_dir.join("cache").join("artwork");
        let db = Database::open(&db_path)?;
        let artwork = ArtworkCache::new(artwork_dir, artwork_max_bytes)?;
        let _ = artwork.prune_orphans(&db)?;
        Ok(Self {
            base_dir: base_dir.to_path_buf(),
            db,
            artwork,
        })
    }

    pub fn open_default() -> Result<Self, StorageError> {
        Self::open_at(&default_data_dir(), DEFAULT_ARTWORK_CACHE_MAX_BYTES)
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn portable_mode_marker_switches_data_dir() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("sc_storage_portable_test_{stamp}"));
        let exe_dir = root.join("app");
        let appdata = root.join("appdata");
        std::fs::create_dir_all(&exe_dir).unwrap();

        assert_eq!(
            resolve_data_dir(Some(&exe_dir), appdata.clone()),
            appdata.join("sc-desktop-player")
        );

        std::fs::write(exe_dir.join("portable.mode"), b"").unwrap();
        assert_eq!(
            resolve_data_dir(Some(&exe_dir), appdata.clone()),
            exe_dir.join("data")
        );
        std::fs::remove_file(exe_dir.join("portable.mode")).unwrap();

        std::fs::write(exe_dir.join("portable.txt"), b"").unwrap();
        assert_eq!(
            resolve_data_dir(Some(&exe_dir), appdata),
            exe_dir.join("data")
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}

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
}

pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("sc-desktop-player")
}

pub struct AppStorage {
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
        Ok(Self { db, artwork })
    }

    pub fn open_default() -> Result<Self, StorageError> {
        Self::open_at(&default_data_dir(), DEFAULT_ARTWORK_CACHE_MAX_BYTES)
    }
}

use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::{Database, StorageError};

pub struct ArtworkCache {
    dir: PathBuf,
    max_bytes: u64,
}

impl ArtworkCache {
    pub fn new(dir: PathBuf, max_bytes: u64) -> Result<Self, StorageError> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir, max_bytes })
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    pub fn hash_url(url: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        hex::encode(hasher.finalize())
    }

    pub fn put(
        &self,
        db: &Database,
        url: &str,
        bytes: &[u8],
        now_unix: u64,
    ) -> Result<PathBuf, StorageError> {
        let hash = Self::hash_url(url);
        let file_name = format!("{hash}.img");
        let final_path = self.dir.join(&file_name);
        let tmp_path = self.dir.join(format!("{hash}.tmp"));

        std::fs::write(&tmp_path, bytes)?;
        if final_path.exists() {
            let _ = std::fs::remove_file(&final_path);
        }
        std::fs::rename(&tmp_path, &final_path)?;

        db.conn().execute(
            "INSERT INTO artwork_cache (url_hash, url, file_name, size_bytes, last_accessed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(url_hash) DO UPDATE SET
               file_name = excluded.file_name,
               size_bytes = excluded.size_bytes,
               last_accessed_at = excluded.last_accessed_at",
            params![hash, url, file_name, bytes.len() as i64, now_unix as i64],
        )?;

        self.evict_if_needed(db)?;
        Ok(final_path)
    }

    pub fn get(
        &self,
        db: &Database,
        url: &str,
        now_unix: u64,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let hash = Self::hash_url(url);
        let file_name: Option<String> = db
            .conn()
            .query_row(
                "SELECT file_name FROM artwork_cache WHERE url_hash = ?1",
                params![hash],
                |r| r.get(0),
            )
            .optional()?;
        let Some(name) = file_name else {
            return Ok(None);
        };
        let path = self.dir.join(name);
        if !path.exists() {
            db.conn()
                .execute("DELETE FROM artwork_cache WHERE url_hash = ?1", params![hash])?;
            return Ok(None);
        }
        let bytes = std::fs::read(&path)?;
        db.conn().execute(
            "UPDATE artwork_cache SET last_accessed_at = ?1 WHERE url_hash = ?2",
            params![now_unix as i64, hash],
        )?;
        Ok(Some(bytes))
    }

    pub fn total_bytes(&self, db: &Database) -> Result<u64, StorageError> {
        let total: i64 = db.conn().query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM artwork_cache",
            [],
            |r| r.get(0),
        )?;
        Ok(total.max(0) as u64)
    }

    pub fn entry_count(&self, db: &Database) -> Result<usize, StorageError> {
        let count: i64 =
            db.conn()
                .query_row("SELECT COUNT(*) FROM artwork_cache", [], |r| r.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub fn clear(&self, db: &Database) -> Result<(), StorageError> {
        let mut stmt = db.conn().prepare("SELECT file_name FROM artwork_cache")?;
        let names = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for name in names.flatten() {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        db.conn().execute("DELETE FROM artwork_cache", [])?;
        Ok(())
    }

    fn evict_if_needed(&self, db: &Database) -> Result<(), StorageError> {
        let mut total = self.total_bytes(db)?;
        if total <= self.max_bytes {
            return Ok(());
        }

        let mut stmt = db.conn().prepare(
            "SELECT url_hash, file_name, size_bytes
             FROM artwork_cache ORDER BY last_accessed_at ASC, url_hash ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?.max(0) as u64,
            ))
        })?;
        let candidates: Vec<_> = rows.filter_map(Result::ok).collect();
        drop(stmt);

        for (hash, file_name, size) in candidates {
            if total <= self.max_bytes {
                break;
            }
            let _ = std::fs::remove_file(self.dir.join(file_name));
            db.conn().execute(
                "DELETE FROM artwork_cache WHERE url_hash = ?1",
                params![hash],
            )?;
            total = total.saturating_sub(size);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn evicts_least_recently_used_entries_under_budget() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("sc-artwork-lru-test-{stamp}"));
        let db = Database::open_in_memory().unwrap();
        let cache = ArtworkCache::new(temp_dir.clone(), 25).unwrap();

        let p1 = cache.put(&db, "https://i1.sndcdn.com/1.jpg", &[1u8; 10], 10).unwrap();
        let p2 = cache.put(&db, "https://i1.sndcdn.com/2.jpg", &[2u8; 10], 20).unwrap();
        // Touch entry 1 so entry 2 becomes least recently used.
        assert_eq!(cache.get(&db, "https://i1.sndcdn.com/1.jpg", 30).unwrap().as_deref(), Some(&[1u8; 10][..]));
        // Inserting entry 3 (10 bytes -> total 30 > 25) must evict entry 2!
        let p3 = cache.put(&db, "https://i1.sndcdn.com/3.jpg", &[3u8; 10], 40).unwrap();

        assert!(p1.exists());
        assert!(!p2.exists());
        assert!(p3.exists());
        assert_eq!(cache.entry_count(&db).unwrap(), 2);
        assert_eq!(cache.total_bytes(&db).unwrap(), 20);
        assert!(cache.get(&db, "https://i1.sndcdn.com/2.jpg", 50).unwrap().is_none());

        cache.clear(&db).unwrap();
        assert_eq!(cache.entry_count(&db).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::{Database, StorageError};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
pub const MAX_ARTWORK_DISK_ENTRIES: usize = 5_000;
const LAST_ACCESS_REFRESH_SECS: u64 = 3_600;

pub struct ArtworkCache {
    dir: PathBuf,
    max_bytes: u64,
}

impl ArtworkCache {
    pub fn new(dir: PathBuf, max_bytes: u64) -> Result<Self, StorageError> {
        std::fs::create_dir_all(&dir)?;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        Ok(Self { dir, max_bytes })
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    pub fn set_max_bytes(&mut self, max_bytes: u64) {
        self.max_bytes = max_bytes;
    }

    pub fn prune_orphans(&self, db: &Database) -> Result<usize, StorageError> {
        let mut stmt = db.conn().prepare("SELECT file_name FROM artwork_cache")?;
        let tracked: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        let mut pruned = 0usize;
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = path.extension().and_then(|e| e.to_str());
                let is_orphan_tmp = ext == Some("tmp");
                let is_orphan_img = ext == Some("img")
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| !tracked.contains(n));
                if (is_orphan_tmp || is_orphan_img) && std::fs::remove_file(&path).is_ok() {
                    pruned += 1;
                }
            }
        }
        Ok(pruned)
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
        if bytes.is_empty() {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "artwork payload is empty",
            )));
        }
        if bytes.len() as u64 > self.max_bytes {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "artwork exceeds cache max_bytes",
            )));
        }
        let hash = Self::hash_url(url);
        let file_name = format!("{hash}.img");
        let final_path = self.dir.join(&file_name);
        let pid = std::process::id();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self.dir.join(format!("{hash}.{pid}.{seq}.tmp"));

        std::fs::write(&tmp_path, bytes)?;
        if let Err(err) = std::fs::rename(&tmp_path, &final_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(StorageError::Io(err));
        }

        if let Err(err) = db.conn().execute(
            "INSERT INTO artwork_cache (url_hash, url, file_name, size_bytes, last_accessed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(url_hash) DO UPDATE SET
               file_name = excluded.file_name,
               size_bytes = excluded.size_bytes,
               last_accessed_at = excluded.last_accessed_at",
            params![hash, url, file_name, bytes.len() as i64, now_unix as i64],
        ) {
            let _ = std::fs::remove_file(&final_path);
            return Err(StorageError::Sqlite(err));
        }

        self.evict_if_needed(db, &hash)?;
        Ok(final_path)
    }

    pub fn get(
        &self,
        db: &Database,
        url: &str,
        now_unix: u64,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let hash = Self::hash_url(url);
        let row: Option<(String, i64)> = db
            .conn()
            .query_row(
                "SELECT file_name, last_accessed_at FROM artwork_cache WHERE url_hash = ?1",
                params![hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((name, last_accessed_at)) = row else {
            return Ok(None);
        };
        let path = self.dir.join(name);
        if !path.exists() {
            db.conn()
                .execute("DELETE FROM artwork_cache WHERE url_hash = ?1", params![hash])?;
            return Ok(None);
        }
        let bytes = std::fs::read(&path)?;
        if now_unix.saturating_sub(last_accessed_at.max(0) as u64) > LAST_ACCESS_REFRESH_SECS {
            db.conn().execute(
                "UPDATE artwork_cache SET last_accessed_at = ?1 WHERE url_hash = ?2",
                params![now_unix as i64, hash],
            )?;
        }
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
        drop(stmt);
        db.conn().execute("DELETE FROM artwork_cache", [])?;
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if matches!(path.extension().and_then(|e| e.to_str()), Some("tmp" | "img")) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        Ok(())
    }

    fn evict_if_needed(&self, db: &Database, keep_hash: &str) -> Result<(), StorageError> {
        let mut total = self.total_bytes(db)?;
        let mut count = self.entry_count(db)?;
        if total <= self.max_bytes && count <= MAX_ARTWORK_DISK_ENTRIES {
            return Ok(());
        }

        let mut skip_offset: usize = 0;
        loop {
            if total <= self.max_bytes && count <= MAX_ARTWORK_DISK_ENTRIES {
                break;
            }
            let mut stmt = db.conn().prepare(
                "SELECT url_hash, file_name, size_bytes
                 FROM artwork_cache WHERE url_hash != ?1
                 ORDER BY last_accessed_at ASC, url_hash ASC
                 LIMIT 64 OFFSET ?2",
            )?;
            let batch: Vec<(String, String, u64)> = stmt
                .query_map(params![keep_hash, skip_offset as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?.max(0) as u64,
                    ))
                })?
                .filter_map(Result::ok)
                .collect();
            drop(stmt);
            if batch.is_empty() {
                break;
            }

            let batch_len = batch.len();
            // Perform filesystem removals outside the SQLite write transaction.
            let mut removed_rows: Vec<(String, u64)> = Vec::new();
            for (hash, file_name, size) in batch {
                if total <= self.max_bytes && count <= MAX_ARTWORK_DISK_ENTRIES {
                    break;
                }
                let removed = match std::fs::remove_file(self.dir.join(file_name)) {
                    Ok(()) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                    Err(_) => false,
                };
                if removed {
                    removed_rows.push((hash, size));
                    total = total.saturating_sub(size);
                    count = count.saturating_sub(1);
                } else {
                    skip_offset = skip_offset.saturating_add(1);
                }
            }

            if !removed_rows.is_empty() {
                let tx = db.conn().unchecked_transaction()?;
                for (hash, _size) in removed_rows {
                    tx.execute(
                        "DELETE FROM artwork_cache WHERE url_hash = ?1",
                        params![hash],
                    )?;
                }
                tx.commit()?;
            } else if batch_len < 64 {
                break;
            }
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

        let p1 = cache.put(&db, "https://i1.sndcdn.com/1.jpg", &[1u8; 10], 10_000).unwrap();
        let p2 = cache.put(&db, "https://i1.sndcdn.com/2.jpg", &[2u8; 10], 10_010).unwrap();
        // Touch entry 1 when not stale -> last_accessed_at stays 10_000.
        assert_eq!(cache.get(&db, "https://i1.sndcdn.com/1.jpg", 10_500).unwrap().as_deref(), Some(&[1u8; 10][..]));
        let ts_before: i64 = db.conn().query_row(
            "SELECT last_accessed_at FROM artwork_cache WHERE url_hash = ?1",
            params![ArtworkCache::hash_url("https://i1.sndcdn.com/1.jpg")],
            |r| r.get(0),
        ).unwrap();
        assert_eq!(ts_before, 10_000);
        // Touch entry 1 once stale (> 3600s old) so entry 2 becomes least recently used.
        assert_eq!(cache.get(&db, "https://i1.sndcdn.com/1.jpg", 14_000).unwrap().as_deref(), Some(&[1u8; 10][..]));
        // Inserting entry 3 (10 bytes -> total 30 > 25) must evict entry 2!
        let p3 = cache.put(&db, "https://i1.sndcdn.com/3.jpg", &[3u8; 10], 14_010).unwrap();

        assert!(p1.exists());
        assert!(!p2.exists());
        assert!(p3.exists());
        assert_eq!(cache.entry_count(&db).unwrap(), 2);
        assert_eq!(cache.total_bytes(&db).unwrap(), 20);
        assert!(cache.get(&db, "https://i1.sndcdn.com/2.jpg", 14_020).unwrap().is_none());

        // Oversize entries are rejected cleanly before writing or evicting existing items.
        assert!(cache.put(&db, "https://i1.sndcdn.com/huge.jpg", &[9u8; 40], 14_030).is_err());
        assert_eq!(cache.entry_count(&db).unwrap(), 2);

        let orphan_tmp = temp_dir.join("orphan.123.0.tmp");
        let orphan_img = temp_dir.join("deadbeef.img");
        std::fs::write(&orphan_tmp, b"tmp").unwrap();
        std::fs::write(&orphan_img, b"img").unwrap();
        assert_eq!(cache.prune_orphans(&db).unwrap(), 2);
        assert!(!orphan_tmp.exists());
        assert!(!orphan_img.exists());
        assert!(p1.exists());
        assert!(p3.exists());

        let orphan_img2 = temp_dir.join("untracked.img");
        std::fs::write(&orphan_img2, b"img2").unwrap();
        cache.clear(&db).unwrap();
        assert_eq!(cache.entry_count(&db).unwrap(), 0);
        assert!(!orphan_img2.exists());

        // set_max_bytes allows dynamic cache budget updates.
        let mut cache = cache;
        cache.set_max_bytes(50);
        assert!(cache.put(&db, "https://i1.sndcdn.com/big.jpg", &[7u8; 40], 15_000).is_ok());
        assert_eq!(cache.total_bytes(&db).unwrap(), 40);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}

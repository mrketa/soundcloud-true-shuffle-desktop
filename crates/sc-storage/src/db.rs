use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use sc_model::{
    AppSettings, AutoLevelStats, BlocklistEntry, BlocklistKind, ListeningSummary, QueueSnapshot,
    SavedMix, SavedMixSource, TopTrackStat, TrackPlayStats,
};
use serde::{Deserialize, Serialize};

use crate::StorageError;

const KV_SETTINGS: &str = "app_settings";
const KV_QUEUE: &str = "saved_queue";
const KV_CLIENT_ID: &str = "cached_client_id";

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS kv_store (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS track_stats (
    track_id INTEGER PRIMARY KEY,
    play_count INTEGER NOT NULL DEFAULT 0,
    total_played_ms INTEGER NOT NULL DEFAULT 0,
    last_played_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS auto_level_cache (
    track_id INTEGER PRIMARY KEY,
    integrated_lufs REAL NOT NULL,
    rms_db REAL NOT NULL,
    peak_db REAL NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS artwork_cache (
    url_hash TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    file_name TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    last_accessed_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_artwork_lru ON artwork_cache (last_accessed_at ASC);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS track_meta_cache (
    track_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
"#;

const SCHEMA_V3: &str = r#"
CREATE INDEX IF NOT EXISTS idx_auto_level_updated ON auto_level_cache (updated_at ASC);
CREATE INDEX IF NOT EXISTS idx_track_meta_updated ON track_meta_cache (updated_at ASC);
CREATE INDEX IF NOT EXISTS idx_track_stats_rank ON track_stats (play_count DESC, total_played_ms DESC);
"#;

const SCHEMA_V4: &str = r#"
CREATE TABLE IF NOT EXISTS blocklist (
    kind TEXT NOT NULL,
    target_id INTEGER NOT NULL,
    label TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (kind, target_id)
);

CREATE TABLE IF NOT EXISTS saved_mixes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    sources_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
"#;

const SCHEMA_V5: &str = r#"
ALTER TABLE auto_level_cache ADD COLUMN is_complete INTEGER NOT NULL DEFAULT 0;
DELETE FROM auto_level_cache;
"#;

const LATEST_SCHEMA_VERSION: u32 = 5;
const MAX_SAVED_MIXES: i64 = 32;

pub const MAX_CACHED_TRACK_ROWS: i64 = 20_000;
const PRUNE_TRIGGER_ROWS: i64 = MAX_CACHED_TRACK_ROWS + 1_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedClientMeta {
    pub client_id: String,
    pub app_version: Option<String>,
    pub saved_at_unix: u64,
}

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA journal_size_limit = 8388608; PRAGMA wal_autocheckpoint = 1000; PRAGMA cache_size = -1500;",
        )?;
        let mut db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    pub fn shrink_memory(&self) -> Result<(), StorageError> {
        self.conn.execute_batch("PRAGMA shrink_memory;")?;
        Ok(())
    }

    pub fn checkpoint(&self) -> Result<(), StorageError> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize; PRAGMA shrink_memory;")?;
        Ok(())
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let mut db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn user_version(&self) -> Result<u32, StorageError> {
        let v: u32 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok(v)
    }

    fn migrate(&mut self) -> Result<(), StorageError> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: u32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if current > LATEST_SCHEMA_VERSION {
            return Err(StorageError::UnsupportedSchemaVersion {
                found: current,
                supported: LATEST_SCHEMA_VERSION,
            });
        }
        if current < 1 {
            tx.execute_batch(SCHEMA_V1)?;
        }
        if current < 2 {
            tx.execute_batch(SCHEMA_V2)?;
        }
        if current < 3 {
            tx.execute_batch(SCHEMA_V3)?;
        }
        if current < 4 {
            tx.execute_batch(SCHEMA_V4)?;
        }
        if current < 5 {
            tx.execute_batch(SCHEMA_V5)?;
        }
        if current < LATEST_SCHEMA_VERSION {
            tx.pragma_update(None, "user_version", LATEST_SCHEMA_VERSION)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn get_kv(&self, key: &str) -> Result<Option<String>, StorageError> {
        let val = self
            .conn
            .query_row(
                "SELECT value FROM kv_store WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(val)
    }

    fn set_kv(&self, key: &str, value: &str, now_unix: u64) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO kv_store (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now_unix as i64],
        )?;
        Ok(())
    }

    pub fn has_saved_settings(&self) -> Result<bool, StorageError> {
        Ok(self.get_kv(KV_SETTINGS)?.is_some())
    }

    pub fn load_settings(&self) -> Result<AppSettings, StorageError> {
        let mut settings = match self.get_kv(KV_SETTINGS)? {
            Some(json) => serde_json::from_str::<AppSettings>(&json).unwrap_or_default(),
            None => AppSettings::default(),
        };
        settings.sanitize();
        Ok(settings)
    }

    pub fn save_settings(
        &self,
        settings: &AppSettings,
        now_unix: u64,
    ) -> Result<(), StorageError> {
        let mut clean = settings.clone();
        clean.sanitize();
        let json = serde_json::to_string(&clean)?;
        self.set_kv(KV_SETTINGS, &json, now_unix)
    }

    pub fn load_queue(&self) -> Result<QueueSnapshot, StorageError> {
        match self.get_kv(KV_QUEUE)? {
            Some(json) => Ok(serde_json::from_str::<QueueSnapshot>(&json).unwrap_or_default()),
            None => Ok(QueueSnapshot::default()),
        }
    }

    pub fn save_queue(&self, queue: &QueueSnapshot) -> Result<(), StorageError> {
        let json = serde_json::to_string(queue)?;
        self.set_kv(KV_QUEUE, &json, queue.updated_at_unix)
    }

    pub fn load_cached_client_id(&self) -> Result<Option<CachedClientMeta>, StorageError> {
        match self.get_kv(KV_CLIENT_ID)? {
            Some(json) => Ok(serde_json::from_str::<CachedClientMeta>(&json).ok()),
            None => Ok(None),
        }
    }

    pub fn save_cached_client_id(
        &self,
        client_id: &str,
        app_version: Option<&str>,
        now_unix: u64,
    ) -> Result<(), StorageError> {
        let meta = CachedClientMeta {
            client_id: client_id.to_string(),
            app_version: app_version.map(str::to_string),
            saved_at_unix: now_unix,
        };
        let json = serde_json::to_string(&meta)?;
        self.set_kv(KV_CLIENT_ID, &json, now_unix)
    }

    pub fn record_track_play(
        &self,
        track_id: u64,
        played_ms: u64,
        now_unix: u64,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO track_stats (track_id, play_count, total_played_ms, last_played_at)
             VALUES (?1, 1, ?2, ?3)
             ON CONFLICT(track_id) DO UPDATE SET
               play_count = play_count + 1,
               total_played_ms = total_played_ms + excluded.total_played_ms,
               last_played_at = excluded.last_played_at",
            params![track_id as i64, played_ms as i64, now_unix as i64],
        )?;
        Ok(())
    }

    pub fn get_track_stats(&self, track_id: u64) -> Result<Option<TrackPlayStats>, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT track_id, play_count, total_played_ms, last_played_at
                 FROM track_stats WHERE track_id = ?1",
                params![track_id as i64],
                |r| {
                    Ok(TrackPlayStats {
                        track_id: r.get::<_, i64>(0)? as u64,
                        play_count: r.get::<_, i64>(1)? as u64,
                        total_played_ms: r.get::<_, i64>(2)? as u64,
                        last_played_at: r.get::<_, i64>(3)? as u64,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn top_played_tracks(&self, limit: usize) -> Result<Vec<TrackPlayStats>, StorageError> {
        let sql_limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT track_id, play_count, total_played_ms, last_played_at
             FROM track_stats ORDER BY play_count DESC, total_played_ms DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![sql_limit], |r| {
            Ok(TrackPlayStats {
                track_id: r.get::<_, i64>(0)? as u64,
                play_count: r.get::<_, i64>(1)? as u64,
                total_played_ms: r.get::<_, i64>(2)? as u64,
                last_played_at: r.get::<_, i64>(3)? as u64,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn upsert_track_meta(
        &self,
        track_id: u64,
        title: &str,
        artist: &str,
        now_unix: u64,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO track_meta_cache (track_id, title, artist, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(track_id) DO UPDATE SET
               title = excluded.title,
               artist = excluded.artist,
               updated_at = excluded.updated_at",
            params![track_id as i64, title, artist, now_unix as i64],
        )?;
        self.prune_cache_table_if_needed("track_meta_cache", true)?;
        Ok(())
    }

    fn prune_cache_table_if_needed(
        &self,
        table: &str,
        preserve_tracked_stats: bool,
    ) -> Result<(), StorageError> {
        let count_sql = format!("SELECT COUNT(*) FROM {table}");
        let count: i64 = self.conn.query_row(&count_sql, [], |r| r.get(0))?;
        if count <= PRUNE_TRIGGER_ROWS {
            return Ok(());
        }
        let excess = count - MAX_CACHED_TRACK_ROWS;
        let sql = if preserve_tracked_stats {
            format!(
                "DELETE FROM {table} WHERE track_id IN (
                    SELECT track_id FROM {table}
                    WHERE track_id NOT IN (SELECT track_id FROM track_stats ORDER BY play_count DESC, total_played_ms DESC LIMIT 500)
                    ORDER BY updated_at ASC LIMIT ?1
                 )"
            )
        } else {
            format!(
                "DELETE FROM {table} WHERE track_id IN (
                    SELECT track_id FROM {table} ORDER BY updated_at ASC LIMIT ?1
                 )"
            )
        };
        self.conn.execute(&sql, params![excess])?;
        Ok(())
    }

    pub fn total_listening_summary(&self) -> Result<ListeningSummary, StorageError> {
        let summary = self.conn.query_row(
            "SELECT COALESCE(SUM(play_count), 0), COALESCE(SUM(total_played_ms), 0), COUNT(*)
             FROM track_stats",
            [],
            |r| {
                Ok(ListeningSummary {
                    total_plays: r.get::<_, i64>(0)? as u64,
                    total_played_ms: r.get::<_, i64>(1)? as u64,
                    unique_tracks: r.get::<_, i64>(2)? as u64,
                })
            },
        )?;
        Ok(summary)
    }

    pub fn top_played_tracks_with_meta(&self, limit: usize) -> Result<Vec<TopTrackStat>, StorageError> {
        let sql_limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT s.track_id, s.play_count, s.total_played_ms, s.last_played_at, m.title, m.artist
             FROM track_stats s
             LEFT JOIN track_meta_cache m ON m.track_id = s.track_id
             ORDER BY s.play_count DESC, s.total_played_ms DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![sql_limit], |r| {
            Ok(TopTrackStat {
                stats: TrackPlayStats {
                    track_id: r.get::<_, i64>(0)? as u64,
                    play_count: r.get::<_, i64>(1)? as u64,
                    total_played_ms: r.get::<_, i64>(2)? as u64,
                    last_played_at: r.get::<_, i64>(3)? as u64,
                },
                title: r.get::<_, Option<String>>(4)?,
                artist: r.get::<_, Option<String>>(5)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn save_auto_level(&self, stats: &AutoLevelStats) -> Result<(), StorageError> {
        self.save_auto_level_checked(stats, true)
    }

    pub fn save_auto_level_checked(
        &self,
        stats: &AutoLevelStats,
        is_complete: bool,
    ) -> Result<(), StorageError> {
        if !stats.integrated_lufs.is_finite()
            || !stats.rms_db.is_finite()
            || !stats.peak_db.is_finite()
            || !(-45.0..=3.0).contains(&stats.integrated_lufs)
        {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO auto_level_cache (track_id, integrated_lufs, rms_db, peak_db, updated_at, is_complete)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(track_id) DO UPDATE SET
               integrated_lufs = excluded.integrated_lufs,
               rms_db = excluded.rms_db,
               peak_db = excluded.peak_db,
               updated_at = excluded.updated_at,
               is_complete = excluded.is_complete
             WHERE excluded.is_complete >= auto_level_cache.is_complete",
            params![
                stats.track_id as i64,
                stats.integrated_lufs as f64,
                stats.rms_db as f64,
                stats.peak_db as f64,
                stats.updated_at_unix as i64,
                i64::from(is_complete),
            ],
        )?;
        self.prune_cache_table_if_needed("auto_level_cache", false)?;
        Ok(())
    }

    pub fn load_auto_level(&self, track_id: u64) -> Result<Option<AutoLevelStats>, StorageError> {
        let row = self
            .conn
            .query_row(
                "SELECT track_id, integrated_lufs, rms_db, peak_db, updated_at
                 FROM auto_level_cache WHERE track_id = ?1",
                params![track_id as i64],
                |r| {
                    let id = r.get::<_, i64>(0)? as u64;
                    let lufs = value_to_finite_f32(r.get::<_, rusqlite::types::Value>(1)?);
                    let rms = value_to_finite_f32(r.get::<_, rusqlite::types::Value>(2)?);
                    let peak = value_to_finite_f32(r.get::<_, rusqlite::types::Value>(3)?);
                    let updated = r.get::<_, Option<i64>>(4)?.unwrap_or(0).max(0) as u64;
                    Ok(match (lufs, rms, peak) {
                        (Some(integrated_lufs), Some(rms_db), Some(peak_db))
                            if (-45.0..=3.0).contains(&integrated_lufs) =>
                        {
                            Some(AutoLevelStats {
                                track_id: id,
                                integrated_lufs,
                                rms_db,
                                peak_db,
                                updated_at_unix: updated,
                            })
                        }
                        _ => None,
                    })
                },
            )
            .optional()?;
        Ok(row.flatten())
    }

    pub fn load_blocklist(&self) -> Result<Vec<BlocklistEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, target_id, label, created_at
             FROM blocklist
             ORDER BY created_at DESC, target_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let kind_str: String = r.get(0)?;
            let target_id = r.get::<_, i64>(1)?.max(0) as u64;
            let label: String = r.get(2)?;
            let created_at = r.get::<_, i64>(3)?.max(0) as u64;
            Ok(BlocklistKind::from_str_opt(&kind_str).map(|kind| BlocklistEntry {
                kind,
                target_id,
                label,
                created_at,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            if let Some(entry) = row? {
                out.push(entry);
            }
        }
        Ok(out)
    }

    pub fn add_blocklist_entry(
        &self,
        kind: BlocklistKind,
        target_id: u64,
        label: &str,
        now_unix: u64,
    ) -> Result<(), StorageError> {
        let clean_label: String = label.trim().chars().take(160).collect();
        self.conn.execute(
            "INSERT INTO blocklist (kind, target_id, label, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(kind, target_id) DO UPDATE SET
                 label = excluded.label,
                 created_at = excluded.created_at",
            params![kind.as_str(), target_id as i64, clean_label, now_unix as i64],
        )?;
        Ok(())
    }

    pub fn remove_blocklist_entry(
        &self,
        kind: BlocklistKind,
        target_id: u64,
    ) -> Result<bool, StorageError> {
        let changed = self.conn.execute(
            "DELETE FROM blocklist WHERE kind = ?1 AND target_id = ?2",
            params![kind.as_str(), target_id as i64],
        )?;
        Ok(changed > 0)
    }

    pub fn load_saved_mixes(&self) -> Result<Vec<SavedMix>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, sources_json, created_at
             FROM saved_mixes
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: i64 = r.get(0)?;
            let name: String = r.get(1)?;
            let json: String = r.get(2)?;
            let created_at = r.get::<_, i64>(3)?.max(0) as u64;
            let sources = serde_json::from_str::<Vec<SavedMixSource>>(&json).ok();
            Ok(sources
                .filter(|s| !s.is_empty())
                .map(|sources| SavedMix {
                    id,
                    name,
                    sources,
                    created_at,
                }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            if let Some(mix) = row? {
                out.push(mix);
            }
        }
        Ok(out)
    }

    pub fn save_mix(
        &self,
        name: &str,
        sources: &[SavedMixSource],
        now_unix: u64,
    ) -> Result<SavedMix, StorageError> {
        let clean_name: String = name.trim().chars().take(80).collect();
        if clean_name.is_empty() {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "mix name must not be empty",
            )));
        }
        if sources.is_empty() {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "mix must contain at least one source",
            )));
        }
        let json = serde_json::to_string(sources)?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO saved_mixes (name, sources_json, created_at) VALUES (?1, ?2, ?3)",
            params![clean_name, json, now_unix as i64],
        )?;
        let id = tx.last_insert_rowid();
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM saved_mixes", [], |r| r.get(0))?;
        if count > MAX_SAVED_MIXES {
            let excess = count - MAX_SAVED_MIXES;
            tx.execute(
                "DELETE FROM saved_mixes WHERE id IN (
                    SELECT id FROM saved_mixes WHERE id != ?2 ORDER BY created_at ASC, id ASC LIMIT ?1
                 )",
                params![excess, id],
            )?;
        }
        tx.commit()?;
        Ok(SavedMix {
            id,
            name: clean_name,
            sources: sources.to_vec(),
            created_at: now_unix,
        })
    }

    pub fn delete_saved_mix(&self, id: i64) -> Result<bool, StorageError> {
        let changed = self
            .conn
            .execute("DELETE FROM saved_mixes WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }
}

fn value_to_finite_f32(val: rusqlite::types::Value) -> Option<f32> {
    let f = match val {
        rusqlite::types::Value::Integer(i) => i as f32,
        rusqlite::types::Value::Real(r) => r as f32,
        _ => return None,
    };
    f.is_finite().then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_model::ThemeMode;

    #[test]
    fn migration_is_idempotent_and_crud_roundtrips() {
        let mut db = Database::open_in_memory().unwrap();
        assert_eq!(db.user_version().unwrap(), 5);
        db.migrate().unwrap();
        assert_eq!(db.user_version().unwrap(), 5);
        assert!(!db.has_saved_settings().unwrap());

        let mut settings = AppSettings::default();
        settings.theme = ThemeMode::SoundCloudOrange;
        settings.volume = 0.42;
        db.save_settings(&settings, 1000).unwrap();
        assert!(db.has_saved_settings().unwrap());
        assert_eq!(db.load_settings().unwrap(), settings);

        let q = QueueSnapshot {
            track_ids: vec![10, 20, 30],
            current_index: 1,
            shuffle_enabled: true,
            history_ids: vec![10],
            updated_at_unix: 1005,
        };
        db.save_queue(&q).unwrap();
        assert_eq!(db.load_queue().unwrap(), q);

        db.record_track_play(42, 120_000, 1010).unwrap();
        db.record_track_play(42, 60_000, 1020).unwrap();
        db.record_track_play(99, 30_000, 1030).unwrap();
        let st = db.get_track_stats(42).unwrap().unwrap();
        assert_eq!(st.play_count, 2);
        assert_eq!(st.total_played_ms, 180_000);
        assert_eq!(db.top_played_tracks(2).unwrap()[0].track_id, 42);

        let al = AutoLevelStats {
            track_id: 42,
            integrated_lufs: -11.4,
            rms_db: -13.2,
            peak_db: -0.3,
            updated_at_unix: 1050,
        };
        db.save_auto_level(&al).unwrap();
        assert_eq!(db.load_auto_level(42).unwrap(), Some(al));

        db.save_cached_client_id("cid_abc", Some("1797597402"), 2000)
            .unwrap();
        let cached = db.load_cached_client_id().unwrap().unwrap();
        assert_eq!(cached.client_id, "cid_abc");
        assert_eq!(cached.app_version.as_deref(), Some("1797597402"));
    }

    #[test]
    fn migrates_v1_database_to_v2_preserving_data_and_stats() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.pragma_update(None, "user_version", 1u32).unwrap();
        conn.execute(
            "INSERT INTO track_stats (track_id, play_count, total_played_ms, last_played_at)
             VALUES (100, 3, 240000, 500)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track_stats (track_id, play_count, total_played_ms, last_played_at)
             VALUES (200, 1, 60000, 600)",
            [],
        )
        .unwrap();

        let mut db = Database { conn };
        db.migrate().unwrap();
        assert_eq!(db.user_version().unwrap(), 5);

        // Existing v1 rows remain intact.
        let summary = db.total_listening_summary().unwrap();
        assert_eq!(
            summary,
            ListeningSummary {
                total_plays: 4,
                total_played_ms: 300_000,
                unique_tracks: 2,
            }
        );

        db.upsert_track_meta(100, "Track One", "Artist A", 700)
            .unwrap();
        let top = db.top_played_tracks_with_meta(10).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].stats.track_id, 100);
        assert_eq!(top[0].title.as_deref(), Some("Track One"));
        assert_eq!(top[0].artist.as_deref(), Some("Artist A"));
        assert_eq!(top[1].stats.track_id, 200);
        assert_eq!(top[1].title, None);
    }

    #[test]
    fn migrates_v4_to_v5_clearing_legacy_auto_level_cache_only() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.execute_batch(SCHEMA_V2).unwrap();
        conn.execute_batch(SCHEMA_V3).unwrap();
        conn.execute_batch(SCHEMA_V4).unwrap();
        conn.pragma_update(None, "user_version", 4u32).unwrap();
        conn.execute(
            "INSERT INTO track_stats (track_id, play_count, total_played_ms, last_played_at)
             VALUES (100, 5, 300000, 999)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO kv_store (key, value, updated_at) VALUES ('k1', 'v1', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO auto_level_cache (track_id, integrated_lufs, rms_db, peak_db, updated_at)
             VALUES (100, -3.5, -6.5, 4.1, 100)",
            [],
        )
        .unwrap();
        let mut db = Database { conn };
        db.migrate().unwrap();
        assert_eq!(db.user_version().unwrap(), 5);
        assert_eq!(db.load_auto_level(100).unwrap(), None);
        assert_eq!(db.total_listening_summary().unwrap().total_plays, 5);
        assert_eq!(db.get_kv("k1").unwrap().as_deref(), Some("v1"));
    }

    #[test]
    fn gracefully_recovers_from_corrupt_json_and_non_finite_auto_level() {
        let db = Database::open_in_memory().unwrap();
        db.set_kv(KV_SETTINGS, "{not valid json", 1).unwrap();
        db.set_kv(KV_QUEUE, "broken", 1).unwrap();
        db.set_kv(KV_CLIENT_ID, "oops", 1).unwrap();

        assert_eq!(db.load_settings().unwrap(), AppSettings::default());
        assert_eq!(db.load_queue().unwrap(), QueueSnapshot::default());
        assert_eq!(db.load_cached_client_id().unwrap(), None);

        let mut dirty = AppSettings::default();
        dirty.volume = 9.0;
        dirty.eq.bands_db[0] = f32::NAN;
        db.save_settings(&dirty, 10).unwrap();
        let loaded = db.load_settings().unwrap();
        assert!((loaded.volume - 1.0).abs() < 1e-6);
        assert_eq!(loaded.eq.bands_db[0], 0.0);

        let bad_al = AutoLevelStats {
            track_id: 77,
            integrated_lufs: f32::NAN,
            rms_db: -12.0,
            peak_db: -1.0,
            updated_at_unix: 100,
        };
        db.save_auto_level(&bad_al).unwrap();
        assert_eq!(db.load_auto_level(77).unwrap(), None);

        // Simulate corrupt text/Infinity row directly in SQLite (SQLite allows text/Inf in NOT NULL REAL columns).
        db.conn()
            .execute(
                "INSERT INTO auto_level_cache (track_id, integrated_lufs, rms_db, peak_db, updated_at, is_complete)
                 VALUES (88, 9e999, 'corrupt', -1.0, 100, 1)",
                [],
            )
            .unwrap();
        assert_eq!(db.load_auto_level(88).unwrap(), None);

        // Out-of-range loudness (-60 LUFS) is rejected on both save and load.
        let too_quiet = AutoLevelStats {
            track_id: 89,
            integrated_lufs: -60.0,
            rms_db: -63.0,
            peak_db: -30.0,
            updated_at_unix: 100,
        };
        db.save_auto_level_checked(&too_quiet, true).unwrap();
        assert_eq!(db.load_auto_level(89).unwrap(), None);

        // Partial measurements must never overwrite complete measurements, while complete upgrades partial.
        let partial = AutoLevelStats {
            track_id: 90,
            integrated_lufs: -18.0,
            rms_db: -21.0,
            peak_db: -2.0,
            updated_at_unix: 10,
        };
        let complete = AutoLevelStats {
            track_id: 90,
            integrated_lufs: -9.5,
            rms_db: -12.5,
            peak_db: -0.2,
            updated_at_unix: 20,
        };
        let late_partial = AutoLevelStats {
            track_id: 90,
            integrated_lufs: -22.0,
            rms_db: -25.0,
            peak_db: -5.0,
            updated_at_unix: 30,
        };
        db.save_auto_level_checked(&partial, false).unwrap();
        assert_eq!(db.load_auto_level(90).unwrap(), Some(partial));
        db.save_auto_level_checked(&complete, true).unwrap();
        assert_eq!(db.load_auto_level(90).unwrap(), Some(complete));
        db.save_auto_level_checked(&late_partial, false).unwrap();
        assert_eq!(db.load_auto_level(90).unwrap(), Some(complete));

        // usize::MAX limit must clamp to i64::MAX without wrapping negative.
        db.record_track_play(1, 1000, 10).unwrap();
        assert_eq!(db.top_played_tracks(usize::MAX).unwrap().len(), 1);
        assert_eq!(db.top_played_tracks_with_meta(usize::MAX).unwrap().len(), 1);
    }

    #[test]
    fn blocklist_and_saved_mixes_crud_and_cap() {
        use sc_model::SavedMixSourceKind;

        let db = Database::open_in_memory().unwrap();
        assert!(db.load_blocklist().unwrap().is_empty());
        db.add_blocklist_entry(BlocklistKind::Track, 111, "Bad Track", 100)
            .unwrap();
        db.add_blocklist_entry(BlocklistKind::Artist, 222, "Bad Artist", 200)
            .unwrap();
        // Upsert updates label/timestamp.
        db.add_blocklist_entry(BlocklistKind::Track, 111, "Updated Track", 300)
            .unwrap();
        let bl = db.load_blocklist().unwrap();
        assert_eq!(bl.len(), 2);
        assert_eq!(bl[0].target_id, 111);
        assert_eq!(bl[0].label, "Updated Track");
        assert_eq!(bl[1].kind, BlocklistKind::Artist);
        assert!(db.remove_blocklist_entry(BlocklistKind::Track, 111).unwrap());
        assert!(!db.remove_blocklist_entry(BlocklistKind::Track, 111).unwrap());
        assert_eq!(db.load_blocklist().unwrap().len(), 1);

        // Saved mixes reject empty name/sources and cap at 32.
        assert!(db.save_mix("   ", &[], 1).is_err());
        let src = vec![
            SavedMixSource {
                kind: SavedMixSourceKind::Likes,
                playlist_id: None,
                label: "Likes".to_string(),
            },
            SavedMixSource {
                kind: SavedMixSourceKind::Playlist,
                playlist_id: Some(77),
                label: "Night Drive".to_string(),
            },
        ];
        assert!(db.save_mix("", &src, 1).is_err());
        assert!(db.save_mix("Empty", &[], 1).is_err());
        let mut last_id = 0;
        for i in 0..36u64 {
            let saved = db.save_mix(&format!("Mix {i}"), &src, 1000 + i).unwrap();
            last_id = saved.id;
        }
        let mixes = db.load_saved_mixes().unwrap();
        assert_eq!(mixes.len(), 32);
        assert_eq!(mixes[0].name, "Mix 35");
        assert_eq!(mixes.last().unwrap().name, "Mix 4");
        assert!(db.delete_saved_mix(last_id).unwrap());
        assert_eq!(db.load_saved_mixes().unwrap().len(), 31);
    }

    #[test]
    fn rejects_future_schema_version_and_prevents_save_mix_self_eviction() {
        use sc_model::SavedMixSourceKind;

        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", LATEST_SCHEMA_VERSION + 1)
            .unwrap();
        let mut future_db = Database { conn };
        let err = future_db.migrate().unwrap_err();
        assert!(matches!(
            err,
            StorageError::UnsupportedSchemaVersion { found: 6, supported: 5 }
        ));

        let db = Database::open_in_memory().unwrap();
        let src = vec![SavedMixSource {
            kind: SavedMixSourceKind::Likes,
            playlist_id: None,
            label: "Likes".to_string(),
        }];
        for i in 0..32u64 {
            db.save_mix(&format!("Existing {i}"), &src, 10_000 + i)
                .unwrap();
        }
        // Backward clock skew: timestamp older than all 32 existing mixes must not self-evict.
        let skewed = db.save_mix("Skewed Clock Mix", &src, 1).unwrap();
        let mixes = db.load_saved_mixes().unwrap();
        assert_eq!(mixes.len(), 32);
        assert!(mixes.iter().any(|m| m.id == skewed.id && m.name == "Skewed Clock Mix"));
    }

    #[test]
    fn file_backed_db_sets_cache_size_and_shrinks_memory() {
        struct TempDirGuard(std::path::PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sc_storage_cache_test_{}_{}",
            std::process::id(),
            unique
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());
        let db_path = dir.join("test.sqlite");

        let db = Database::open(&db_path).unwrap();
        let cache_size: i64 = db
            .conn()
            .query_row("PRAGMA cache_size", [], |row| row.get(0))
            .unwrap();
        assert_eq!(cache_size, -1500);
        db.shrink_memory().unwrap();
        db.checkpoint().unwrap();
    }
}

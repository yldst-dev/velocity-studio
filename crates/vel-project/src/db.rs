use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use vel_schema::{AssetStorageMode, MediaAsset, MediaKind, ProxyStatus, TimeUs};

use crate::ProjectError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramePtsRecord {
    pub asset_id: String,
    pub frame_index: u64,
    pub pts_us: TimeUs,
    pub byte_offset: u64,
    pub is_keyframe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderCacheEntry {
    pub cache_key: String,
    pub rel_path: String,
    pub category: String,
    pub size_bytes: u64,
    pub last_accessed_at: i64,
}

pub struct ProjectIndexDb {
    conn: Connection,
}

impl ProjectIndexDb {
    pub fn open(path: &Path) -> Result<Self, ProjectError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "mmap_size", 67_108_864i64)?;
        conn.pragma_update(None, "cache_size", -16_384i64)?;
        conn.pragma_update(None, "busy_timeout", 5_000i64)?;
        let _ = conn.pragma_update(None, "auto_vacuum", "INCREMENTAL");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS assets (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                storage_mode TEXT NOT NULL,
                original_path TEXT NOT NULL,
                bundle_rel_path TEXT,
                proxy_rel_path TEXT,
                waveform_rel_path TEXT,
                content_hash_xxh3 TEXT NOT NULL,
                file_size_bytes INTEGER NOT NULL,
                duration_us INTEGER NOT NULL,
                width INTEGER,
                height INTEGER,
                fps_num INTEGER,
                fps_den INTEGER,
                is_vfr INTEGER NOT NULL,
                proxy_status TEXT NOT NULL,
                is_offline INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_assets_hash ON assets(content_hash_xxh3);
            CREATE TABLE IF NOT EXISTS frame_pts_index (
                asset_id TEXT NOT NULL,
                frame_index INTEGER NOT NULL,
                pts_us INTEGER NOT NULL,
                byte_offset INTEGER NOT NULL,
                is_keyframe INTEGER NOT NULL,
                PRIMARY KEY (asset_id, frame_index),
                FOREIGN KEY (asset_id) REFERENCES assets(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_frame_pts_lookup ON frame_pts_index(asset_id, pts_us);
            CREATE TABLE IF NOT EXISTS render_cache (
                cache_key TEXT PRIMARY KEY,
                rel_path TEXT NOT NULL,
                category TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                last_accessed_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_render_cache_lru ON render_cache(last_accessed_at ASC);",
        )?;
        Ok(Self { conn })
    }

    pub fn upsert_asset(&self, asset: &MediaAsset) -> Result<(), ProjectError> {
        let kind = match asset.kind {
            MediaKind::Video => "Video",
            MediaKind::Audio => "Audio",
        };
        let storage_mode = match asset.storage_mode {
            AssetStorageMode::CopyToBundle => "CopyToBundle",
            AssetStorageMode::LeaveInPlace => "LeaveInPlace",
        };
        let proxy_status = match asset.proxy_status {
            ProxyStatus::None => "None",
            ProxyStatus::Pending => "Pending",
            ProxyStatus::Ready => "Ready",
            ProxyStatus::Failed => "Failed",
        };
        let (fps_num, fps_den) = asset
            .fps
            .map(|r| (Some(i64::from(r.num)), Some(i64::from(r.den))))
            .unwrap_or((None, None));
        let now = now_epoch_ms();

        self.conn.execute(
            "INSERT INTO assets (
                id, name, kind, storage_mode, original_path, bundle_rel_path,
                proxy_rel_path, waveform_rel_path, content_hash_xxh3, file_size_bytes,
                duration_us, width, height, fps_num, fps_den, is_vfr, proxy_status,
                is_offline, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19
            )
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                kind = excluded.kind,
                storage_mode = excluded.storage_mode,
                original_path = excluded.original_path,
                bundle_rel_path = excluded.bundle_rel_path,
                proxy_rel_path = excluded.proxy_rel_path,
                waveform_rel_path = excluded.waveform_rel_path,
                content_hash_xxh3 = excluded.content_hash_xxh3,
                file_size_bytes = excluded.file_size_bytes,
                duration_us = excluded.duration_us,
                width = excluded.width,
                height = excluded.height,
                fps_num = excluded.fps_num,
                fps_den = excluded.fps_den,
                is_vfr = excluded.is_vfr,
                proxy_status = excluded.proxy_status,
                is_offline = excluded.is_offline,
                updated_at = excluded.updated_at",
            params![
                asset.id,
                asset.name,
                kind,
                storage_mode,
                asset.original_path,
                asset.bundle_rel_path,
                asset.proxy_rel_path,
                asset.waveform_rel_path,
                asset.content_hash_xxh3,
                i64::try_from(asset.file_size_bytes).unwrap_or(i64::MAX),
                i64::try_from(asset.duration_us).unwrap_or(i64::MAX),
                asset.width.map(i64::from),
                asset.height.map(i64::from),
                fps_num,
                fps_den,
                if asset.is_vfr { 1i64 } else { 0i64 },
                proxy_status,
                if asset.is_offline { 1i64 } else { 0i64 },
                now,
            ],
        )?;
        Ok(())
    }

    pub fn prune_assets_not_in(&self, active_ids: &HashSet<&str>) -> Result<usize, ProjectError> {
        let stale: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT id FROM assets")?;
            stmt.query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|id| !active_ids.contains(id.as_str()))
                .collect()
        };
        if stale.is_empty() {
            return Ok(0);
        }
        self.conn.execute_batch("SAVEPOINT prune_assets;")?;
        let outcome = (|| -> Result<usize, ProjectError> {
            let mut del = self.conn.prepare("DELETE FROM assets WHERE id = ?1")?;
            for id in &stale {
                del.execute(params![id])?;
            }
            Ok(stale.len())
        })();
        match outcome {
            Ok(removed) => {
                self.conn.execute_batch("RELEASE SAVEPOINT prune_assets;")?;
                Ok(removed)
            }
            Err(err) => {
                let _ = self.conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT prune_assets; RELEASE SAVEPOINT prune_assets;",
                );
                Err(err)
            }
        }
    }

    pub fn count_assets(&self) -> Result<usize, ProjectError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub fn insert_frame_pts_batch(
        &mut self,
        records: &[FramePtsRecord],
    ) -> Result<(), ProjectError> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO frame_pts_index (
                    asset_id, frame_index, pts_us, byte_offset, is_keyframe
                ) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for rec in records {
                stmt.execute(params![
                    rec.asset_id,
                    i64::try_from(rec.frame_index).unwrap_or(i64::MAX),
                    i64::try_from(rec.pts_us).unwrap_or(i64::MAX),
                    i64::try_from(rec.byte_offset).unwrap_or(i64::MAX),
                    if rec.is_keyframe { 1i64 } else { 0i64 },
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn find_nearest_keyframe(
        &self,
        asset_id: &str,
        target_pts_us: TimeUs,
    ) -> Result<Option<FramePtsRecord>, ProjectError> {
        self.conn
            .query_row(
                "SELECT asset_id, frame_index, pts_us, byte_offset, is_keyframe
                 FROM frame_pts_index
                 WHERE asset_id = ?1 AND is_keyframe = 1 AND pts_us <= ?2
                 ORDER BY pts_us DESC
                 LIMIT 1",
                params![asset_id, i64::try_from(target_pts_us).unwrap_or(i64::MAX)],
                |row| {
                    Ok(FramePtsRecord {
                        asset_id: row.get(0)?,
                        frame_index: row.get::<_, i64>(1)?.max(0) as u64,
                        pts_us: row.get::<_, i64>(2)?.max(0) as u64,
                        byte_offset: row.get::<_, i64>(3)?.max(0) as u64,
                        is_keyframe: row.get::<_, i64>(4)? != 0,
                    })
                },
            )
            .optional()
            .map_err(ProjectError::from)
    }

    pub fn upsert_cache_entry(&self, entry: &RenderCacheEntry) -> Result<(), ProjectError> {
        self.conn.execute(
            "INSERT INTO render_cache (
                cache_key, rel_path, category, size_bytes, last_accessed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(cache_key) DO UPDATE SET
                rel_path = excluded.rel_path,
                category = excluded.category,
                size_bytes = excluded.size_bytes,
                last_accessed_at = excluded.last_accessed_at",
            params![
                entry.cache_key,
                entry.rel_path,
                entry.category,
                i64::try_from(entry.size_bytes).unwrap_or(i64::MAX),
                entry.last_accessed_at,
            ],
        )?;
        Ok(())
    }

    pub fn touch_cache_entry(&self, cache_key: &str, accessed_at: i64) -> Result<(), ProjectError> {
        self.conn.execute(
            "UPDATE render_cache SET last_accessed_at = ?2 WHERE cache_key = ?1",
            params![cache_key, accessed_at],
        )?;
        Ok(())
    }

    pub fn total_cache_bytes(&self) -> Result<u64, ProjectError> {
        let total: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM render_cache",
            [],
            |row| row.get(0),
        )?;
        Ok(total.max(0) as u64)
    }

    pub fn list_cache_lru(&self) -> Result<Vec<RenderCacheEntry>, ProjectError> {
        let mut stmt = self.conn.prepare(
            "SELECT cache_key, rel_path, category, size_bytes, last_accessed_at
             FROM render_cache
             ORDER BY last_accessed_at ASC, cache_key ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(RenderCacheEntry {
                cache_key: row.get(0)?,
                rel_path: row.get(1)?,
                category: row.get(2)?,
                size_bytes: row.get::<_, i64>(3)?.max(0) as u64,
                last_accessed_at: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn remove_cache_entry(&self, cache_key: &str) -> Result<(), ProjectError> {
        self.conn.execute(
            "DELETE FROM render_cache WHERE cache_key = ?1",
            params![cache_key],
        )?;
        Ok(())
    }

    pub fn compact(&self) -> Result<(), ProjectError> {
        let _ = self.conn.execute_batch(
            "PRAGMA incremental_vacuum;
             PRAGMA wal_checkpoint(TRUNCATE);",
        );
        Ok(())
    }
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

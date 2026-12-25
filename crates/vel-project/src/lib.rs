pub mod db;
pub mod fcpxml;
pub mod hash;
pub mod storage;
pub mod wal;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use thiserror::Error;
use vel_schema::{
    BackupSnapshotInfo, EngineDiagnostic, EntityId, ProjectSchema, ProjectTransaction, Rational,
};

pub use db::{FramePtsRecord, ProjectIndexDb, RenderCacheEntry, now_epoch_ms};
pub use fcpxml::{export_project_fcpxml, render_project_fcpxml};
pub use hash::compute_partial_xxh3;
pub use storage::{
    CacheEvictionReport, IngestOutcome, MediaIngestMeta, atomic_write_bytes, enforce_cache_limit,
    find_relink_matches_in_dir, has_macos_package_bundle_bit, ingest_media_file,
    list_rolling_backups, mark_macos_package_bundle, prune_orphaned_bundle_files,
    put_render_cache_file, read_project, read_project_with_backup_fallback,
    relink_offline_assets_in_dir, resolve_asset_path, scan_offline_assets, stage_media_file,
    verify_export_disk_space, write_project_atomic, write_rolling_backup,
};
pub use wal::{ReplayStats, WalJournal};

pub const DEFAULT_CACHE_LIMIT_BYTES: u64 = 25 * 1024 * 1024 * 1024;
pub const BACKUP_INTERVAL_SECS: u64 = 15 * 60;
pub const PARTIAL_HASH_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Invalid bundle layout at {0}")]
    InvalidBundle(PathBuf),
    #[error("Insufficient disk space: required {required} bytes, available {available} bytes")]
    InsufficientDiskSpace { required: u64, available: u64 },
}

#[derive(Debug, Clone)]
pub struct BundlePaths {
    pub root: PathBuf,
}

impl BundlePaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn project_json(&self) -> PathBuf {
        self.root.join("project.json")
    }

    pub fn index_sqlite(&self) -> PathBuf {
        self.root.join("index.sqlite")
    }

    pub fn journal_wal(&self) -> PathBuf {
        self.root.join("journal.wal")
    }

    pub fn original_media_dir(&self) -> PathBuf {
        self.root.join("Original Media")
    }

    pub fn proxy_media_dir(&self) -> PathBuf {
        self.root.join("Proxy Media")
    }

    pub fn render_cache_dir(&self) -> PathBuf {
        self.root.join("Render Cache")
    }

    pub fn rife_flows_dir(&self) -> PathBuf {
        self.render_cache_dir().join("rife_flows")
    }

    pub fn waveforms_dir(&self) -> PathBuf {
        self.render_cache_dir().join("waveforms")
    }

    pub fn thumbnails_dir(&self) -> PathBuf {
        self.render_cache_dir().join("thumbnails")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("Backups")
    }

    pub fn ensure_layout(&self) -> Result<(), ProjectError> {
        for dir in [
            &self.root,
            &self.original_media_dir(),
            &self.proxy_media_dir(),
            &self.rife_flows_dir(),
            &self.waveforms_dir(),
            &self.thumbnails_dir(),
            &self.backups_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        let _ = mark_macos_package_bundle(&self.root);
        Ok(())
    }

    pub fn is_valid_bundle(path: &Path) -> bool {
        if !path.is_dir() {
            return false;
        }
        if path.join("project.json").is_file() {
            return true;
        }
        let backups = path.join("Backups");
        backups.is_dir()
            && std::fs::read_dir(&backups)
                .map(|mut rd| {
                    rd.any(|entry| {
                        entry
                            .ok()
                            .and_then(|e| {
                                (e.path().extension().and_then(|x| x.to_str()) == Some("json"))
                                    .then_some(())
                            })
                            .is_some()
                    })
                })
                .unwrap_or(false)
    }
}

pub struct ProjectBundle {
    pub paths: BundlePaths,
    pub db: ProjectIndexDb,
    pub wal: WalJournal,
    pub project: Arc<ProjectSchema>,
    pub cache_limit_bytes: u64,
    last_backup_secs: u64,
    indexed_project: Option<Arc<ProjectSchema>>,
    revision: u64,
    written_revision: Arc<Mutex<u64>>,
}

pub struct CheckpointJob {
    pub paths: BundlePaths,
    pub project: Arc<ProjectSchema>,
    wal_len: u64,
    revision: u64,
    written_revision: Arc<Mutex<u64>>,
}

impl CheckpointJob {
    pub fn write(&self) -> Result<(), ProjectError> {
        let mut written = self
            .written_revision
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *written < self.revision {
            write_project_atomic(&self.paths, &self.project)?;
            *written = self.revision;
        }
        Ok(())
    }
}

impl ProjectBundle {
    pub fn create(
        root: impl Into<PathBuf>,
        name: impl Into<String>,
        width: u32,
        height: u32,
        fps: Rational,
    ) -> Result<Self, ProjectError> {
        let project = ProjectSchema::new(name, width, height, fps);
        Self::create_from_project(root, project)
    }

    pub fn create_from_project(
        root: impl Into<PathBuf>,
        project: ProjectSchema,
    ) -> Result<Self, ProjectError> {
        let paths = BundlePaths::new(root);
        paths.ensure_layout()?;
        write_project_atomic(&paths, &project)?;
        let db = ProjectIndexDb::open(&paths.index_sqlite())?;
        for asset in project.assets.values() {
            db.upsert_asset(asset)?;
        }
        let active_ids: HashSet<&str> = project.assets.keys().map(String::as_str).collect();
        db.prune_assets_not_in(&active_ids)?;
        let wal = WalJournal::new(paths.journal_wal());
        wal.truncate_after_checkpoint()?;
        Ok(Self::assemble(paths, db, wal, project))
    }

    fn assemble(
        paths: BundlePaths,
        db: ProjectIndexDb,
        wal: WalJournal,
        project: ProjectSchema,
    ) -> Self {
        Self {
            paths,
            db,
            wal,
            project: Arc::new(project),
            cache_limit_bytes: DEFAULT_CACHE_LIMIT_BYTES,
            last_backup_secs: 0,
            indexed_project: None,
            revision: 0,
            written_revision: Arc::default(),
        }
    }

    pub fn open(
        root: impl Into<PathBuf>,
    ) -> Result<(Self, ReplayStats, Vec<EngineDiagnostic>), ProjectError> {
        let paths = BundlePaths::new(root);
        if !BundlePaths::is_valid_bundle(&paths.root) {
            return Err(ProjectError::InvalidBundle(paths.root));
        }
        paths.ensure_layout()?;
        let (mut project, recovered_from_backup) = read_project_with_backup_fallback(&paths)?;
        let db = ProjectIndexDb::open(&paths.index_sqlite())?;
        let wal = WalJournal::new(paths.journal_wal());
        let mut replay = wal.replay_into(&mut project)?;
        replay.recovered_from_backup = recovered_from_backup;
        project.sync_all_linked_audio_velocity();
        let separated_audio = project.separate_audio_track_roles();
        if recovered_from_backup
            || separated_audio
            || replay.applied_transactions > 0
            || replay.truncated_tail_lines > 0
            || replay.corrupt_entries_dropped > 0
        {
            write_project_atomic(&paths, &project)?;
            wal.truncate_after_checkpoint()?;
        }
        for asset in project.assets.values() {
            db.upsert_asset(asset)?;
        }
        let active_ids: HashSet<&str> = project.assets.keys().map(String::as_str).collect();
        db.prune_assets_not_in(&active_ids)?;
        let mut diagnostics = scan_offline_assets(&paths, &db, &mut project)?;
        if replay.corrupt_entries_dropped > 0 {
            diagnostics.push(EngineDiagnostic::journal_corrupted(
                replay.corrupt_entries_dropped,
            ));
        }
        Ok((Self::assemble(paths, db, wal, project), replay, diagnostics))
    }

    pub fn record_wal_only(
        &mut self,
        mut tx: ProjectTransaction,
    ) -> Result<ProjectTransaction, ProjectError> {
        if tx.seq <= self.project.last_seq {
            tx.seq = self.project.last_seq.saturating_add(1);
        }
        self.wal.append(&tx)?;
        tx.apply(Arc::make_mut(&mut self.project));
        Ok(tx)
    }

    pub fn commit_transaction(
        &mut self,
        tx: ProjectTransaction,
    ) -> Result<ProjectTransaction, ProjectError> {
        let applied = self.record_wal_only(tx)?;
        self.checkpoint()?;
        Ok(applied)
    }

    pub fn checkpoint(&mut self) -> Result<(), ProjectError> {
        self.begin_checkpoint().write()?;
        self.wal.truncate_after_checkpoint()?;
        self.sync_asset_index()
    }

    pub fn begin_checkpoint(&mut self) -> CheckpointJob {
        self.revision += 1;
        CheckpointJob {
            paths: self.paths.clone(),
            project: Arc::clone(&self.project),
            wal_len: self.wal.len_bytes(),
            revision: self.revision,
            written_revision: Arc::clone(&self.written_revision),
        }
    }

    pub fn finish_checkpoint(&mut self, job: &CheckpointJob) -> Result<(), ProjectError> {
        if !Arc::ptr_eq(&self.written_revision, &job.written_revision) {
            return Ok(());
        }
        self.wal.discard_checkpointed(job.wal_len)?;
        self.sync_asset_index()
    }

    fn sync_asset_index(&mut self) -> Result<(), ProjectError> {
        if self
            .indexed_project
            .as_ref()
            .is_some_and(|indexed| indexed.assets == self.project.assets)
        {
            return Ok(());
        }
        for asset in self.project.assets.values() {
            self.db.upsert_asset(asset)?;
        }
        let active_ids: HashSet<&str> = self.project.assets.keys().map(String::as_str).collect();
        self.db.prune_assets_not_in(&active_ids)?;
        self.indexed_project = Some(Arc::clone(&self.project));
        Ok(())
    }

    pub fn maybe_snapshot_backup(
        &mut self,
        now_secs: u64,
        max_backups: usize,
    ) -> Result<Option<PathBuf>, ProjectError> {
        self.maybe_snapshot_backup_with_interval(now_secs, BACKUP_INTERVAL_SECS, max_backups)
    }

    pub fn maybe_snapshot_backup_with_interval(
        &mut self,
        now_secs: u64,
        interval_secs: u64,
        max_backups: usize,
    ) -> Result<Option<PathBuf>, ProjectError> {
        if !self.claim_due_backup(now_secs, interval_secs) {
            return Ok(None);
        }
        write_rolling_backup(&self.paths, &self.project, now_secs, max_backups).map(Some)
    }

    pub fn claim_due_backup(&mut self, now_secs: u64, interval_secs: u64) -> bool {
        let is_due = self.last_backup_secs == 0
            || now_secs.saturating_sub(self.last_backup_secs) >= interval_secs.max(60);
        if is_due {
            self.last_backup_secs = now_secs;
        }
        is_due
    }

    pub fn create_backup_now(
        &mut self,
        now_secs: u64,
        max_backups: usize,
    ) -> Result<BackupSnapshotInfo, ProjectError> {
        let path = write_rolling_backup(&self.paths, &self.project, now_secs, max_backups)?;
        self.last_backup_secs = now_secs;
        let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("backup.json")
            .to_string();
        Ok(BackupSnapshotInfo {
            filename,
            created_unix_secs: now_secs,
            size_bytes,
            last_seq: self.project.last_seq,
        })
    }

    pub fn list_backups(&self) -> Result<Vec<BackupSnapshotInfo>, ProjectError> {
        list_rolling_backups(&self.paths)
    }

    pub fn restore_backup(&mut self, filename: &str, now_secs: u64) -> Result<(), ProjectError> {
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains("..")
            || !filename.ends_with(".json")
        {
            return Err(ProjectError::InvalidBundle(
                self.paths.backups_dir().join(filename),
            ));
        }
        let target = self.paths.backups_dir().join(filename);
        let raw = std::fs::read(&target)?;
        let mut restored: ProjectSchema = serde_json::from_slice(&raw)?;
        restored.sync_all_linked_audio_velocity();
        restored.separate_audio_track_roles();
        let _ = scan_offline_assets(&self.paths, &self.db, &mut restored)?;
        let _ = write_rolling_backup(&self.paths, &self.project, now_secs, 24);
        self.project = Arc::new(restored);
        self.checkpoint()?;
        Ok(())
    }

    pub fn ingest_file(
        &mut self,
        source_path: &Path,
        meta: MediaIngestMeta,
    ) -> Result<IngestOutcome, ProjectError> {
        let outcome = ingest_media_file(&self.paths, &self.db, source_path, meta)?;
        Arc::make_mut(&mut self.project)
            .assets
            .insert(outcome.asset.id.clone(), outcome.asset.clone());
        Ok(outcome)
    }

    pub fn scan_offline(&mut self) -> Result<Vec<EngineDiagnostic>, ProjectError> {
        scan_offline_assets(&self.paths, &self.db, Arc::make_mut(&mut self.project))
    }

    pub fn relink_from_dir(&mut self, search_root: &Path) -> Result<Vec<EntityId>, ProjectError> {
        relink_offline_assets_in_dir(&self.db, Arc::make_mut(&mut self.project), search_root)
    }

    pub fn apply_relink_matches(
        &mut self,
        matches: &[(EntityId, PathBuf)],
    ) -> Result<Vec<EntityId>, ProjectError> {
        let project = Arc::make_mut(&mut self.project);
        let mut relinked = Vec::new();
        for (asset_id, path) in matches {
            if let Some(asset) = project.assets.get_mut(asset_id)
                && asset.is_offline
            {
                asset.original_path = path.to_string_lossy().into_owned();
                asset.is_offline = false;
                self.db.upsert_asset(asset)?;
                relinked.push(asset_id.clone());
            }
        }
        Ok(relinked)
    }

    pub fn enforce_cache_cap(&self) -> Result<CacheEvictionReport, ProjectError> {
        enforce_cache_limit(&self.paths, &self.db, self.cache_limit_bytes)
    }

    pub fn compact(&mut self) -> Result<u64, ProjectError> {
        self.checkpoint()?;
        let mut freed = prune_orphaned_bundle_files(&self.paths, &self.project)?;
        let cache = self.enforce_cache_cap()?;
        freed = freed.saturating_add(cache.freed_bytes);
        self.db.compact()?;
        let _ = mark_macos_package_bundle(&self.paths.root);
        Ok(freed)
    }
}

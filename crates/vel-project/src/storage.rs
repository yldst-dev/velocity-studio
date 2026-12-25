use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sysinfo::Disks;
use vel_schema::{
    AssetStorageMode, BackupSnapshotInfo, EngineDiagnostic, EntityId, MediaAsset, MediaKind,
    ProjectSchema, ProxyStatus, Rational, TimeUs, new_entity_id,
};

use crate::db::{ProjectIndexDb, RenderCacheEntry, now_epoch_ms};
use crate::hash::compute_partial_xxh3;
use crate::{BundlePaths, ProjectError};

#[cfg(target_os = "macos")]
mod macos_pkg {
    use std::ffi::{CString, c_char, c_int, c_uint, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const FINDER_INFO_XATTR: &[u8] = b"com.apple.FinderInfo\0";
    const FINDER_INFO_LEN: usize = 32;
    const K_HAS_BUNDLE_HI: u8 = 0x20;

    unsafe extern "C" {
        fn getxattr(
            path: *const c_char,
            name: *const c_char,
            value: *mut c_void,
            size: usize,
            position: u32,
            options: c_int,
        ) -> isize;
        fn setxattr(
            path: *const c_char,
            name: *const c_char,
            value: *const c_void,
            size: usize,
            position: u32,
            options: c_int,
        ) -> c_int;
        fn clonefile(src: *const c_char, dst: *const c_char, flags: c_uint) -> c_int;
    }

    pub fn mark_package_bundle(path: &Path) -> bool {
        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let attr = FINDER_INFO_XATTR.as_ptr().cast::<c_char>();
        let mut info = [0u8; FINDER_INFO_LEN];
        let read_len = unsafe {
            getxattr(
                c_path.as_ptr(),
                attr,
                info.as_mut_ptr().cast::<c_void>(),
                FINDER_INFO_LEN,
                0,
                0,
            )
        };
        if read_len == FINDER_INFO_LEN as isize && (info[8] & K_HAS_BUNDLE_HI) != 0 {
            return true;
        }
        if read_len != FINDER_INFO_LEN as isize {
            info.fill(0);
        }
        info[8] |= K_HAS_BUNDLE_HI;
        unsafe {
            setxattr(
                c_path.as_ptr(),
                attr,
                info.as_ptr().cast::<c_void>(),
                FINDER_INFO_LEN,
                0,
                0,
            ) == 0
        }
    }

    pub fn has_package_bundle_bit(path: &Path) -> bool {
        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let attr = FINDER_INFO_XATTR.as_ptr().cast::<c_char>();
        let mut info = [0u8; FINDER_INFO_LEN];
        let read_len = unsafe {
            getxattr(
                c_path.as_ptr(),
                attr,
                info.as_mut_ptr().cast::<c_void>(),
                FINDER_INFO_LEN,
                0,
                0,
            )
        };
        read_len == FINDER_INFO_LEN as isize && (info[8] & K_HAS_BUNDLE_HI) != 0
    }

    pub fn try_clonefile(src: &Path, dst: &Path) -> bool {
        let (Ok(c_src), Ok(c_dst)) = (
            CString::new(src.as_os_str().as_bytes()),
            CString::new(dst.as_os_str().as_bytes()),
        ) else {
            return false;
        };
        unsafe { clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) == 0 }
    }
}

pub fn mark_macos_package_bundle(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_pkg::mark_package_bundle(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

pub fn has_macos_package_bundle_bit(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_pkg::has_package_bundle_bit(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

fn try_cow_clone(src: &Path, dst: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_pkg::try_clonefile(src, dst)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src, dst);
        false
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IngestOutcome {
    pub asset: MediaAsset,
    pub used_hard_link: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEvictionReport {
    pub evicted_keys: Vec<String>,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
}

pub fn atomic_write_bytes(target: &Path, data: &[u8]) -> Result<(), ProjectError> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_name = format!(
        "{}.{pid}.{seq}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project.json")
    );
    let tmp_path = target.with_file_name(tmp_name);
    let write_res = (|| -> Result<(), ProjectError> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    #[cfg(unix)]
    if let Some(parent) = target.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

pub fn write_project_atomic(
    paths: &BundlePaths,
    project: &ProjectSchema,
) -> Result<(), ProjectError> {
    let json = serde_json::to_vec(project)?;
    atomic_write_bytes(&paths.project_json(), &json)
}

pub fn read_project(paths: &BundlePaths) -> Result<ProjectSchema, ProjectError> {
    let raw = fs::read(paths.project_json())?;
    let project: ProjectSchema = serde_json::from_slice(&raw)?;
    Ok(project)
}

pub fn read_project_with_backup_fallback(
    paths: &BundlePaths,
) -> Result<(ProjectSchema, bool), ProjectError> {
    match read_project(paths) {
        Ok(project) => Ok((project, false)),
        Err(primary_err) => {
            let backups_dir = paths.backups_dir();
            if backups_dir.is_dir()
                && let Ok(entries) = fs::read_dir(&backups_dir)
            {
                let mut candidates: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|entry| entry.path()))
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
                    .collect();
                candidates.sort();
                candidates.reverse();
                for candidate in candidates {
                    if let Ok(raw) = fs::read(&candidate)
                        && let Ok(project) = serde_json::from_slice::<ProjectSchema>(&raw)
                    {
                        return Ok((project, true));
                    }
                }
            }
            Err(primary_err)
        }
    }
}

pub fn list_rolling_backups(paths: &BundlePaths) -> Result<Vec<BackupSnapshotInfo>, ProjectError> {
    let backups_dir = paths.backups_dir();
    if !backups_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(&backups_dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    entries.sort();
    entries.reverse();

    let mut out = Vec::new();
    for path in entries {
        let Some(filename) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        let Ok(project) = serde_json::from_slice::<ProjectSchema>(&raw) else {
            continue;
        };
        let parsed_ts = filename
            .strip_prefix("project-")
            .and_then(|s| s.strip_suffix(".json"))
            .and_then(|digits| digits.parse::<u64>().ok())
            .unwrap_or(0);
        out.push(BackupSnapshotInfo {
            filename,
            created_unix_secs: parsed_ts,
            size_bytes: meta.len(),
            last_seq: project.last_seq,
        });
    }
    Ok(out)
}

pub fn write_rolling_backup(
    paths: &BundlePaths,
    project: &ProjectSchema,
    timestamp_secs: u64,
    max_backups: usize,
) -> Result<PathBuf, ProjectError> {
    let backups_dir = paths.backups_dir();
    fs::create_dir_all(&backups_dir)?;
    let backup_path = backups_dir.join(format!("project-{timestamp_secs:020}.json"));
    let json = serde_json::to_vec(project)?;
    atomic_write_bytes(&backup_path, &json)?;

    let mut entries: Vec<PathBuf> = fs::read_dir(&backups_dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    entries.sort();

    let limit = max_backups.max(1);
    while entries.len() > limit {
        let oldest = entries.remove(0);
        let _ = fs::remove_file(oldest);
    }

    Ok(backup_path)
}

#[derive(Debug, Clone, Copy)]
pub struct MediaIngestMeta {
    pub kind: MediaKind,
    pub storage_mode: AssetStorageMode,
    pub duration_us: TimeUs,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<Rational>,
    pub is_vfr: bool,
}

pub fn stage_media_file(
    paths: &BundlePaths,
    source_path: &Path,
    meta: MediaIngestMeta,
) -> Result<IngestOutcome, ProjectError> {
    let MediaIngestMeta {
        kind,
        storage_mode,
        duration_us,
        width,
        height,
        fps,
        is_vfr,
    } = meta;
    let (content_hash_xxh3, file_size_bytes) = compute_partial_xxh3(source_path)?;
    let id = new_entity_id();
    let file_name = source_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("media.bin")
        .to_string();

    let (bundle_rel_path, used_hard_link) = match storage_mode {
        AssetStorageMode::CopyToBundle => {
            fs::create_dir_all(paths.original_media_dir())?;
            let sanitized_name = sanitize_file_name(&file_name);
            let target_file_name = format!("{id}_{sanitized_name}");
            let target_path = paths.original_media_dir().join(&target_file_name);

            let linked = if try_cow_clone(source_path, &target_path) {
                true
            } else {
                match fs::hard_link(source_path, &target_path) {
                    Ok(()) => true,
                    Err(_) => {
                        stream_copy_atomic(source_path, &target_path)?;
                        false
                    }
                }
            };
            (Some(format!("Original Media/{target_file_name}")), linked)
        }
        AssetStorageMode::LeaveInPlace => (None, false),
    };

    let asset = MediaAsset {
        id,
        name: file_name,
        kind,
        storage_mode,
        original_path: source_path.to_string_lossy().into_owned(),
        bundle_rel_path,
        proxy_rel_path: None,
        waveform_rel_path: None,
        thumbnail_rel_path: None,
        content_hash_xxh3,
        file_size_bytes,
        duration_us,
        width,
        height,
        fps,
        is_vfr,
        proxy_status: if is_vfr {
            ProxyStatus::Pending
        } else {
            ProxyStatus::None
        },
        is_offline: false,
        corrupt_intervals: Vec::new(),
        game_profile: None,
        highlights: Vec::new(),
        clip_role: Default::default(),
        footage_segments: Vec::new(),
        scene_cuts_us: Vec::new(),
    };

    Ok(IngestOutcome {
        asset,
        used_hard_link,
    })
}

pub fn ingest_media_file(
    paths: &BundlePaths,
    db: &ProjectIndexDb,
    source_path: &Path,
    meta: MediaIngestMeta,
) -> Result<IngestOutcome, ProjectError> {
    let outcome = stage_media_file(paths, source_path, meta)?;
    db.upsert_asset(&outcome.asset)?;
    Ok(outcome)
}

pub fn resolve_asset_path(paths: &BundlePaths, asset: &MediaAsset) -> PathBuf {
    if let Some(rel) = &asset.bundle_rel_path {
        let bundled = paths.root.join(rel);
        if bundled.is_file() {
            return bundled;
        }
    }
    PathBuf::from(&asset.original_path)
}

pub fn scan_offline_assets(
    paths: &BundlePaths,
    db: &ProjectIndexDb,
    project: &mut ProjectSchema,
) -> Result<Vec<EngineDiagnostic>, ProjectError> {
    let mut diagnostics = Vec::new();
    for asset in project.assets.values_mut() {
        let resolved = resolve_asset_path(paths, asset);
        let offline = !resolved.is_file();
        if asset.is_offline != offline {
            asset.is_offline = offline;
            db.upsert_asset(asset)?;
        }
        if offline {
            diagnostics.push(EngineDiagnostic::media_offline(
                asset.id.clone(),
                &asset.name,
            ));
        }
    }
    Ok(diagnostics)
}

pub fn find_relink_matches_in_dir(
    offline_targets: &[(EntityId, u64, String)],
    search_root: &Path,
) -> Vec<(EntityId, PathBuf)> {
    let mut offline_by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, (_, size, _)) in offline_targets.iter().enumerate() {
        offline_by_size.entry(*size).or_default().push(idx);
    }
    let mut matched = vec![false; offline_targets.len()];
    let mut remaining_offline = offline_targets.len();
    if remaining_offline == 0 {
        return Vec::new();
    }

    const MAX_RELINK_DEPTH: usize = 32;
    const MAX_RELINK_DIRS: usize = 50_000;
    let mut stack = vec![(search_root.to_path_buf(), 0usize)];
    let mut visited_dirs = 0usize;
    let mut results = Vec::new();

    while let Some((dir, depth)) = stack.pop() {
        if remaining_offline == 0 || visited_dirs >= MAX_RELINK_DIRS {
            break;
        }
        visited_dirs += 1;
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if remaining_offline == 0 {
                break;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                if depth < MAX_RELINK_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let size = meta.len();
            let Some(candidate_indices) = offline_by_size.get(&size) else {
                continue;
            };
            if !candidate_indices.iter().any(|&i| !matched[i]) {
                continue;
            }
            let Ok((hash, _)) = compute_partial_xxh3(&path) else {
                continue;
            };

            for &idx in candidate_indices {
                if !matched[idx] && offline_targets[idx].2 == hash {
                    matched[idx] = true;
                    results.push((offline_targets[idx].0.clone(), path.clone()));
                    remaining_offline = remaining_offline.saturating_sub(1);
                }
            }
        }
    }

    results
}

pub fn relink_offline_assets_in_dir(
    db: &ProjectIndexDb,
    project: &mut ProjectSchema,
    search_root: &Path,
) -> Result<Vec<EntityId>, ProjectError> {
    let targets: Vec<(EntityId, u64, String)> = project
        .assets
        .values()
        .filter(|asset| asset.is_offline)
        .map(|asset| {
            (
                asset.id.clone(),
                asset.file_size_bytes,
                asset.content_hash_xxh3.clone(),
            )
        })
        .collect();
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let matches = find_relink_matches_in_dir(&targets, search_root);
    let mut relinked = Vec::new();
    for (asset_id, path) in matches {
        if let Some(asset) = project.assets.get_mut(&asset_id)
            && asset.is_offline
        {
            asset.original_path = path.to_string_lossy().into_owned();
            asset.is_offline = false;
            db.upsert_asset(asset)?;
            relinked.push(asset_id);
        }
    }
    Ok(relinked)
}

pub fn put_render_cache_file(
    paths: &BundlePaths,
    db: &ProjectIndexDb,
    cache_key: &str,
    category: &str,
    file_name: &str,
    bytes: &[u8],
    accessed_at: Option<i64>,
) -> Result<PathBuf, ProjectError> {
    let rel_path = format!("Render Cache/{category}/{file_name}");
    let full_path = paths.root.join(&rel_path);
    atomic_write_bytes(&full_path, bytes)?;
    db.upsert_cache_entry(&RenderCacheEntry {
        cache_key: cache_key.to_string(),
        rel_path,
        category: category.to_string(),
        size_bytes: bytes.len() as u64,
        last_accessed_at: accessed_at.unwrap_or_else(now_epoch_ms),
    })?;
    Ok(full_path)
}

pub fn enforce_cache_limit(
    paths: &BundlePaths,
    db: &ProjectIndexDb,
    limit_bytes: u64,
) -> Result<CacheEvictionReport, ProjectError> {
    let mut total = db.total_cache_bytes()?;
    let mut evicted_keys = Vec::new();
    let mut freed_bytes = 0u64;

    if total > limit_bytes {
        let entries = db.list_cache_lru()?;
        for entry in entries {
            if total <= limit_bytes {
                break;
            }
            let target = paths.root.join(&entry.rel_path);
            if target.exists() {
                let _ = fs::remove_file(&target);
            }
            db.remove_cache_entry(&entry.cache_key)?;
            total = total.saturating_sub(entry.size_bytes);
            freed_bytes = freed_bytes.saturating_add(entry.size_bytes);
            evicted_keys.push(entry.cache_key);
        }
    }

    Ok(CacheEvictionReport {
        evicted_keys,
        freed_bytes,
        remaining_bytes: total,
    })
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(target_os = "windows")]
fn path_under_mount(path: &Path, mount: &Path) -> bool {
    if path.starts_with(mount) {
        return true;
    }
    let p = path.to_string_lossy().to_ascii_lowercase();
    let m = mount.to_string_lossy().to_ascii_lowercase();
    Path::new(&p).starts_with(Path::new(&m))
}

#[cfg(not(target_os = "windows"))]
fn path_under_mount(path: &Path, mount: &Path) -> bool {
    path.starts_with(mount)
}

pub fn verify_export_disk_space(
    target_path: &Path,
    required_bytes: u64,
) -> Result<u64, ProjectError> {
    let canonical = if target_path.exists() {
        fs::canonicalize(target_path)?
    } else if let Some(parent) = target_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
        fs::canonicalize(parent)?
    } else {
        std::env::current_dir()?
    };
    let normalized = strip_verbatim_prefix(&canonical);

    let disks = Disks::new_with_refreshed_list();
    let best_match = disks
        .list()
        .iter()
        .filter(|disk| path_under_mount(&normalized, disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len());

    let Some(disk) = best_match else {
        return Ok(u64::MAX);
    };
    let available = disk.available_space();
    if available < required_bytes {
        return Err(ProjectError::InsufficientDiskSpace {
            required: required_bytes,
            available,
        });
    }
    Ok(available)
}

fn stream_copy_atomic(src: &Path, dst: &Path) -> Result<(), ProjectError> {
    static COPY_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = COPY_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let base = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("media.bin");
    let tmp_path = dst.with_file_name(format!("{base}.{pid}.{seq}.copy.tmp"));
    let copy_res = (|| -> Result<(), ProjectError> {
        let mut reader = BufReader::with_capacity(256 * 1024, File::open(src)?);
        let mut writer = BufWriter::with_capacity(256 * 1024, File::create(&tmp_path)?);
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
        }
        writer.flush()?;
        writer
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()?;
        Ok(())
    })();
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, dst) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

pub fn prune_orphaned_bundle_files(
    paths: &BundlePaths,
    project: &ProjectSchema,
) -> Result<u64, ProjectError> {
    let mut keep_paths: HashSet<PathBuf> = HashSet::new();
    for asset in project.assets.values() {
        for rel in [
            asset.bundle_rel_path.as_deref(),
            asset.proxy_rel_path.as_deref(),
            asset.waveform_rel_path.as_deref(),
            asset.thumbnail_rel_path.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            keep_paths.insert(paths.root.join(rel));
        }
        keep_paths.insert(paths.waveforms_dir().join(format!("{}.wf", asset.id)));
        keep_paths.insert(paths.waveforms_dir().join(format!("{}.L.wf", asset.id)));
        keep_paths.insert(paths.waveforms_dir().join(format!("{}.R.wf", asset.id)));
        keep_paths.insert(paths.thumbnails_dir().join(format!("{}.webp", asset.id)));
    }
    let mut freed = 0u64;
    for dir in [
        paths.original_media_dir(),
        paths.proxy_media_dir(),
        paths.waveforms_dir(),
        paths.thumbnails_dir(),
    ] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || keep_paths.contains(&path) {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(&path).is_ok() {
                freed = freed.saturating_add(size);
            }
        }
    }
    Ok(freed)
}

fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "media.bin".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vel_schema::{AssetStorageMode, MediaAsset, MediaKind, ProxyStatus, Rational};

    #[test]
    fn sanitize_file_name_blocks_control_chars_and_dot_segments() {
        assert_eq!(sanitize_file_name(""), "media.bin");
        assert_eq!(sanitize_file_name("."), "media.bin");
        assert_eq!(sanitize_file_name(".."), "media.bin");
        assert_eq!(sanitize_file_name("a/b\\c\n\0.mp4"), "a_b_c__.mp4");
    }

    #[test]
    fn prune_orphaned_bundle_files_preserves_stereo_waveforms_and_drops_orphans() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let paths = BundlePaths::new(dir.path().join("test.vproj"));
        paths.ensure_layout().expect("dirs");
        let mut project = ProjectSchema::new("t", 1920, 1080, Rational::FPS_60);
        let asset_id = "asset-keep".to_string();
        project.assets.insert(
            asset_id.clone(),
            MediaAsset {
                id: asset_id.clone(),
                name: "bgm.wav".to_string(),
                kind: MediaKind::Audio,
                original_path: "/tmp/bgm.wav".to_string(),
                bundle_rel_path: None,
                proxy_rel_path: None,
                waveform_rel_path: None,
                thumbnail_rel_path: None,
                storage_mode: AssetStorageMode::CopyToBundle,
                proxy_status: ProxyStatus::None,
                content_hash_xxh3: "abc".to_string(),
                file_size_bytes: 12,
                duration_us: 1_000_000,
                width: None,
                height: None,
                fps: None,
                is_vfr: false,
                is_offline: false,
                game_profile: None,
                highlights: Vec::new(),
                clip_role: Default::default(),
                footage_segments: Vec::new(),
                scene_cuts_us: Vec::new(),
                corrupt_intervals: Vec::new(),
            },
        );
        let keep_mono = paths.waveforms_dir().join(format!("{asset_id}.wf"));
        let keep_l = paths.waveforms_dir().join(format!("{asset_id}.L.wf"));
        let keep_r = paths.waveforms_dir().join(format!("{asset_id}.R.wf"));
        let keep_thumb = paths.thumbnails_dir().join(format!("{asset_id}.webp"));
        let orphan = paths.waveforms_dir().join("deleted.L.wf");
        for p in [&keep_mono, &keep_l, &keep_r, &keep_thumb, &orphan] {
            fs::write(p, b"123456").expect("write");
        }
        let freed = prune_orphaned_bundle_files(&paths, &project).expect("prune");
        assert_eq!(freed, 6);
        assert!(keep_mono.is_file());
        assert!(keep_l.is_file());
        assert!(keep_r.is_file());
        assert!(keep_thumb.is_file());
        assert!(!orphan.exists());
    }

    #[test]
    fn relink_skips_cyclic_symlinks_and_disk_space_accepts_bare_filename() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path();
        let target = root.join("clip.mp4");
        fs::write(&target, b"hello world").expect("write");
        let (hash, size) = compute_partial_xxh3(&target).expect("hash");
        let sub = root.join("nested");
        fs::create_dir(&sub).expect("mkdir");
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(root, sub.join("cycle"));
        }
        let matches = find_relink_matches_in_dir(&[("a1".to_string(), size, hash)], root);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].1, target);

        let avail = verify_export_disk_space(Path::new("bare_output_nonexistent.mp4"), 1)
            .expect("disk space check on bare filename");
        assert!(avail >= 1);
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Work\out.mp4")),
            PathBuf::from(r"C:\Work\out.mp4")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\nas\share\out.mp4")),
            PathBuf::from(r"\\nas\share\out.mp4")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new("/tmp/out.mp4")),
            PathBuf::from("/tmp/out.mp4")
        );
    }
}

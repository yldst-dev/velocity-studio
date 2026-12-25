use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use vel_schema::{AppPreferences, ProjectSchema, RecentProjectEntry};

use crate::dirs::EngineDirs;

static PREF_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn atomic_write_json(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let seq = PREF_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_name);
    let write_res = (|| -> Result<(), String> {
        let mut f = File::create(&tmp).map_err(|err| err.to_string())?;
        f.write_all(bytes).map_err(|err| err.to_string())?;
        f.sync_all().map_err(|err| err.to_string())?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

pub fn load_preferences(dirs: &EngineDirs) -> AppPreferences {
    let mut prefs = fs::read_to_string(dirs.preferences_path())
        .ok()
        .and_then(|raw| serde_json::from_str::<AppPreferences>(&raw).ok())
        .unwrap_or_default()
        .sanitized();

    if prefs.default_project_dir.trim().is_empty() {
        prefs.default_project_dir = dirs.default_projects_dir.to_string_lossy().to_string();
    }
    prefs
}

pub fn save_preferences(
    dirs: &EngineDirs,
    prefs: AppPreferences,
) -> Result<AppPreferences, String> {
    let mut clean = prefs.sanitized();
    if clean.default_project_dir.trim().is_empty() {
        clean.default_project_dir = dirs.default_projects_dir.to_string_lossy().to_string();
    }
    let path = dirs.preferences_path();
    let json = serde_json::to_vec_pretty(&clean).map_err(|err| err.to_string())?;
    atomic_write_json(&path, &json)?;
    Ok(clean)
}

pub fn record_recent_project(dirs: &EngineDirs, bundle_path: &str, project: &ProjectSchema) {
    let mut prefs = load_preferences(dirs);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    prefs
        .recent_projects
        .retain(|entry| entry.bundle_path != bundle_path);
    prefs.recent_projects.insert(
        0,
        RecentProjectEntry {
            name: project.meta.name.clone(),
            bundle_path: bundle_path.to_string(),
            width: project.meta.width,
            height: project.meta.height,
            fps: project.meta.fps,
            last_opened_unix_ms: now_ms,
        },
    );
    let _ = save_preferences(dirs, prefs);
}

pub fn remove_recent_project(
    dirs: &EngineDirs,
    bundle_path: &str,
) -> Result<AppPreferences, String> {
    let mut prefs = load_preferences(dirs);
    prefs
        .recent_projects
        .retain(|entry| entry.bundle_path != bundle_path);
    save_preferences(dirs, prefs)
}

pub fn load_layout(dirs: &EngineDirs) -> BTreeMap<String, f32> {
    fs::read_to_string(dirs.layout_path())
        .ok()
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, f32>>(&raw).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, share)| (0.0..=1.0).contains(share))
        .collect()
}

pub fn save_layout(dirs: &EngineDirs, layout: &BTreeMap<String, f32>) -> Result<(), String> {
    let path = dirs.layout_path();
    let clean: BTreeMap<&String, f32> = layout
        .iter()
        .filter(|(_, share)| share.is_finite())
        .map(|(k, &v)| (k, v))
        .collect();
    let json = serde_json::to_vec_pretty(&clean).map_err(|err| err.to_string())?;
    atomic_write_json(&path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_survives_a_restart_and_drops_broken_shares() {
        let root = std::env::temp_dir().join(format!("vs-layout-{}", vel_schema::new_entity_id()));
        let dirs = EngineDirs::for_root(&root);
        assert!(load_layout(&dirs).is_empty());
        let layout = BTreeMap::from([("edit.left".to_string(), 0.2), ("bad".to_string(), 7.0)]);
        save_layout(&dirs, &layout).unwrap();
        assert_eq!(
            load_layout(&dirs),
            BTreeMap::from([("edit.left".to_string(), 0.2)])
        );
        fs::remove_dir_all(root).unwrap();
    }
}

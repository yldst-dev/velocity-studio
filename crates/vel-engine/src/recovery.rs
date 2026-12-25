use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::dirs::EngineDirs;

static SESSION_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSessionRecord {
    pub bundle_path: String,
    pub project_name: String,
    pub last_seq: u64,
    pub playhead_us: u64,
    pub pid: u32,
    pub updated_unix_ms: u64,
    pub clean_shutdown: bool,
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn write_session_record(path: &Path, record: &ActiveSessionRecord) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let seq = SESSION_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_name);
    let json = serde_json::to_vec_pretty(record).map_err(|err| err.to_string())?;
    let write_res = (|| -> Result<(), String> {
        let mut f = File::create(&tmp).map_err(|err| err.to_string())?;
        f.write_all(&json).map_err(|err| err.to_string())?;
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

pub fn read_session_record(path: &Path) -> Option<ActiveSessionRecord> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<ActiveSessionRecord>(&raw).ok()
}

pub fn is_unclean_crash(record: &ActiveSessionRecord) -> bool {
    !record.clean_shutdown
        && !record.bundle_path.trim().is_empty()
        && Path::new(&record.bundle_path).is_dir()
}

pub fn mark_session_active(
    dirs: &EngineDirs,
    bundle_path: &str,
    project_name: &str,
    last_seq: u64,
    playhead_us: u64,
) {
    let path = dirs.session_file_path();
    let record = ActiveSessionRecord {
        bundle_path: bundle_path.to_string(),
        project_name: project_name.to_string(),
        last_seq,
        playhead_us,
        pid: std::process::id(),
        updated_unix_ms: now_unix_ms(),
        clean_shutdown: false,
    };
    let _ = write_session_record(&path, &record);
}

pub fn mark_session_clean_shutdown(dirs: &EngineDirs, playhead_us: u64) {
    let path = dirs.session_file_path();
    if let Some(mut record) = read_session_record(&path) {
        record.clean_shutdown = true;
        record.playhead_us = playhead_us;
        record.updated_unix_ms = now_unix_ms();
        let _ = write_session_record(&path, &record);
    }
}

pub fn inspect_unclean_session(dirs: &EngineDirs) -> Option<ActiveSessionRecord> {
    let record = read_session_record(&dirs.session_file_path())?;
    is_unclean_crash(&record).then_some(record)
}

pub fn install_crash_hook(app_data_dir: PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = app_data_dir.join("crash_reports");
        if fs::create_dir_all(&dir).is_ok() {
            let ts = now_unix_secs();
            let report_path = dir.join(format!("crash-{ts}.log"));
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".to_string());
            let payload = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("panic");
            let body = format!("timestamp={ts}\nlocation={location}\nmessage={payload}\n");
            let _ = fs::write(report_path, body);
        }
        prev(info);
    }));
}

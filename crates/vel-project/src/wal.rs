use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vel_schema::{ProjectSchema, ProjectTransaction};

use crate::ProjectError;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalEnvelope {
    seq: u64,
    crc32: u32,
    payload: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayStats {
    pub applied_transactions: usize,
    pub skipped_already_persisted: usize,
    pub truncated_tail_lines: usize,
    pub corrupt_entries_dropped: usize,
    pub recovered_from_backup: bool,
}

#[derive(Debug, Clone)]
pub struct WalJournal {
    path: PathBuf,
}

impl WalJournal {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, transaction: &ProjectTransaction) -> Result<(), ProjectError> {
        let payload = serde_json::to_string(transaction)?;
        let crc32 = crc32fast::hash(payload.as_bytes());
        let envelope = WalEnvelope {
            seq: transaction.seq,
            crc32,
            payload,
        };
        let mut line = serde_json::to_string(&envelope)?;
        line.push('\n');

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        Ok(())
    }

    pub fn replay_into(&self, project: &mut ProjectSchema) -> Result<ReplayStats, ProjectError> {
        if !self.path.exists() {
            return Ok(ReplayStats::default());
        }

        let raw = std::fs::read(&self.path)?;
        let lines: Vec<&[u8]> = raw
            .split(|&byte| byte == b'\n')
            .map(<[u8]>::trim_ascii)
            .filter(|line| !line.is_empty())
            .collect();
        let total_lines = lines.len();
        let mut stats = ReplayStats::default();

        for (index, line) in lines.into_iter().enumerate() {
            let Some(tx) = decode_entry(line) else {
                if index + 1 == total_lines {
                    stats.truncated_tail_lines += 1;
                } else {
                    stats.corrupt_entries_dropped = total_lines - index;
                    std::fs::copy(&self.path, self.path.with_extension("wal.corrupt"))?;
                }
                break;
            };
            if tx.seq <= project.last_seq {
                stats.skipped_already_persisted += 1;
                continue;
            }
            tx.apply(project);
            stats.applied_transactions += 1;
        }

        Ok(stats)
    }

    pub fn len_bytes(&self) -> u64 {
        std::fs::metadata(&self.path)
            .map(|meta| meta.len())
            .unwrap_or(0)
    }

    pub fn truncate_after_checkpoint(&self) -> Result<(), ProjectError> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        file.sync_all()?;
        Ok(())
    }

    pub fn discard_checkpointed(&self, checkpointed_len: u64) -> Result<(), ProjectError> {
        if checkpointed_len > 0 && self.len_bytes() == checkpointed_len {
            OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&self.path)?;
        }
        Ok(())
    }
}

fn decode_entry(line: &[u8]) -> Option<ProjectTransaction> {
    let envelope: WalEnvelope = serde_json::from_slice(line).ok()?;
    if crc32fast::hash(envelope.payload.as_bytes()) != envelope.crc32 {
        return None;
    }
    let tx: ProjectTransaction = serde_json::from_str(&envelope.payload).ok()?;
    if tx.seq != envelope.seq {
        return None;
    }
    Some(tx)
}

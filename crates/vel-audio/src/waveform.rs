use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use vel_schema::TimeUs;

use crate::AudioError;

const MAGIC: &[u8; 8] = b"VELWF01\0";
pub const WAVEFORM_MIP_BINS: [usize; 3] = [256, 1024, 4096];
const MAX_WAVEFORM_LEVELS: usize = 16;
const MAX_WAVEFORM_PEAKS: usize = 4_000_000;

static WF_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_wf_tmp_path(target: &Path) -> PathBuf {
    let seq = WF_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut name = target.as_os_str().to_os_string();
    name.push(format!(".{}.{}.wf.tmp", std::process::id(), seq));
    PathBuf::from(name)
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaveformMipLevel {
    pub samples_per_bin: u32,
    pub peaks: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaveformCache {
    pub sample_rate: u32,
    pub duration_us: TimeUs,
    pub levels: Vec<WaveformMipLevel>,
}

impl WaveformCache {
    pub fn build(mono: &[f32], sample_rate: u32, duration_us: TimeUs) -> Self {
        let levels = WAVEFORM_MIP_BINS
            .iter()
            .map(|&bin_size| {
                let mut peaks = Vec::with_capacity(mono.len().div_ceil(bin_size));
                for chunk in mono.chunks(bin_size) {
                    let mut mn = f32::INFINITY;
                    let mut mx = f32::NEG_INFINITY;
                    for &s in chunk {
                        if s.is_finite() {
                            mn = mn.min(s);
                            mx = mx.max(s);
                        }
                    }
                    if !mn.is_finite() {
                        mn = 0.0;
                    }
                    if !mx.is_finite() {
                        mx = 0.0;
                    }
                    peaks.push((mn, mx));
                }
                WaveformMipLevel {
                    samples_per_bin: bin_size as u32,
                    peaks,
                }
            })
            .collect();

        Self {
            sample_rate: sample_rate.max(1),
            duration_us,
            levels,
        }
    }

    pub fn write_to_file(&self, path: &Path) -> Result<(), AudioError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let tmp = unique_wf_tmp_path(path);
        let write_res = (|| -> Result<(), AudioError> {
            let file = File::create(&tmp)?;
            let mut writer = BufWriter::new(file);
            writer.write_all(MAGIC)?;
            writer.write_all(&self.sample_rate.to_le_bytes())?;
            writer.write_all(&self.duration_us.to_le_bytes())?;
            writer.write_all(&(self.levels.len() as u32).to_le_bytes())?;
            for level in &self.levels {
                writer.write_all(&level.samples_per_bin.to_le_bytes())?;
                writer.write_all(&(level.peaks.len() as u32).to_le_bytes())?;
                for &(mn, mx) in &level.peaks {
                    writer.write_all(&mn.to_le_bytes())?;
                    writer.write_all(&mx.to_le_bytes())?;
                }
            }
            writer.flush()?;
            writer
                .into_inner()
                .map_err(|e| e.into_error())?
                .sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn read_from_file(path: &Path) -> Result<Self, AudioError> {
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut reader = BufReader::new(file);
        let mut magic = [0u8; 8];
        reader.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(AudioError::Decode(
                "Invalid .wf waveform header".to_string(),
            ));
        }
        let sample_rate = read_u32(&mut reader)?;
        let duration_us = read_u64(&mut reader)?;
        let level_count = read_u32(&mut reader)? as usize;
        if level_count > MAX_WAVEFORM_LEVELS {
            return Err(AudioError::Decode(
                "Waveform level count exceeds limit".to_string(),
            ));
        }
        let mut levels = Vec::with_capacity(level_count);
        for _ in 0..level_count {
            let samples_per_bin = read_u32(&mut reader)?;
            let peak_count = read_u32(&mut reader)? as usize;
            let bytes_needed = (peak_count as u64).saturating_mul(8);
            if peak_count > MAX_WAVEFORM_PEAKS || bytes_needed > file_len {
                return Err(AudioError::Decode(
                    "Waveform peak count exceeds file bounds".to_string(),
                ));
            }
            let mut peaks = Vec::with_capacity(peak_count);
            for _ in 0..peak_count {
                let raw_mn = read_f32(&mut reader)?;
                let raw_mx = read_f32(&mut reader)?;
                let mn = if raw_mn.is_finite() { raw_mn } else { 0.0 };
                let mx = if raw_mx.is_finite() { raw_mx } else { 0.0 };
                peaks.push((mn, mx));
            }
            levels.push(WaveformMipLevel {
                samples_per_bin: samples_per_bin.max(1),
                peaks,
            });
        }
        Ok(Self {
            sample_rate: sample_rate.max(1),
            duration_us,
            levels,
        })
    }
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32, AudioError> {
    let mut b = [0u8; 4];
    reader.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64<R: Read>(reader: &mut R) -> Result<u64, AudioError> {
    let mut b = [0u8; 8];
    reader.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_f32<R: Read>(reader: &mut R) -> Result<f32, AudioError> {
    let mut b = [0u8; 4];
    reader.read_exact(&mut b)?;
    Ok(f32::from_le_bytes(b))
}

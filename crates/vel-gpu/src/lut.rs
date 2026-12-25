use std::path::Path;

use crate::GpuError;

#[derive(Debug, Clone)]
pub struct CubeLut3D {
    pub title: String,
    pub size: u32,
    pub rgba8_data: Vec<u8>,
}

impl CubeLut3D {
    pub fn identity(size: u32) -> Self {
        let n = size.clamp(2, 65);
        let denom = (n - 1).max(1) as f32;
        let mut rgba8_data = Vec::with_capacity((n * n * n * 4) as usize);
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    rgba8_data.push(((r as f32 / denom) * 255.0).round() as u8);
                    rgba8_data.push(((g as f32 / denom) * 255.0).round() as u8);
                    rgba8_data.push(((b as f32 / denom) * 255.0).round() as u8);
                    rgba8_data.push(255);
                }
            }
        }
        Self {
            title: "Identity".to_string(),
            size: n,
            rgba8_data,
        }
    }

    pub fn from_file(path: &Path) -> Result<Self, GpuError> {
        const MAX_LUT_BYTES: u64 = 32 * 1024 * 1024;
        let meta = std::fs::metadata(path)?;
        if meta.len() > MAX_LUT_BYTES {
            return Err(GpuError::DeviceRequest(format!(
                "LUT file too large ({} bytes, max {MAX_LUT_BYTES})",
                meta.len()
            )));
        }
        let raw = std::fs::read_to_string(path)?;
        let mut parsed = Self::parse_str(&raw)?;
        if parsed.title.is_empty() {
            parsed.title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Custom LUT")
                .to_string();
        }
        Ok(parsed)
    }

    pub fn parse_str(contents: &str) -> Result<Self, GpuError> {
        let mut title = String::new();
        let mut size: Option<u32> = None;
        let mut domain_min = [0.0f32; 3];
        let mut domain_max = [1.0f32; 3];
        let mut entries: Vec<[f32; 3]> = Vec::new();

        for raw_line in contents.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("TITLE") {
                title = rest.trim().trim_matches('"').to_string();
                continue;
            }
            if let Some(rest) = line.strip_prefix("LUT_3D_SIZE") {
                let parsed = rest
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| GpuError::DeviceRequest("Invalid LUT_3D_SIZE".to_string()))?;
                if !(2..=65).contains(&parsed) {
                    return Err(GpuError::DeviceRequest(format!(
                        "Unsupported LUT_3D_SIZE {parsed} (expected 2..=65)"
                    )));
                }
                size = Some(parsed);
                continue;
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MIN") {
                let vals: Vec<f32> = rest
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f32>().ok().filter(|v| v.is_finite()))
                    .collect();
                if vals.len() == 3 {
                    domain_min = [vals[0], vals[1], vals[2]];
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MAX") {
                let vals: Vec<f32> = rest
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f32>().ok().filter(|v| v.is_finite()))
                    .collect();
                if vals.len() == 3 {
                    domain_max = [vals[0], vals[1], vals[2]];
                }
                continue;
            }
            let nums: Vec<f32> = line
                .split_whitespace()
                .filter_map(|t| t.parse::<f32>().ok().filter(|v| v.is_finite()))
                .collect();
            if nums.len() == 3 && entries.len() < 65 * 65 * 65 {
                entries.push([nums[0], nums[1], nums[2]]);
            }
        }

        let n = size.ok_or_else(|| {
            GpuError::DeviceRequest("Missing LUT_3D_SIZE header in .cube file".to_string())
        })?;
        let expected = (n * n * n) as usize;
        if entries.len() < expected {
            return Err(GpuError::DeviceRequest(format!(
                "Truncated .cube LUT: expected {expected} triplets, found {}",
                entries.len()
            )));
        }

        let safe_span = |a: f32, b: f32| {
            let d = b - a;
            if d.is_finite() { d.max(1e-5) } else { 1.0 }
        };
        let span = [
            safe_span(domain_min[0], domain_max[0]),
            safe_span(domain_min[1], domain_max[1]),
            safe_span(domain_min[2], domain_max[2]),
        ];
        let mut rgba8_data = Vec::with_capacity(expected * 4);
        for rgb in entries.into_iter().take(expected) {
            let r = ((rgb[0] - domain_min[0]) / span[0]).clamp(0.0, 1.0);
            let g = ((rgb[1] - domain_min[1]) / span[1]).clamp(0.0, 1.0);
            let b = ((rgb[2] - domain_min[2]) / span[2]).clamp(0.0, 1.0);
            rgba8_data.push((r * 255.0).round() as u8);
            rgba8_data.push((g * 255.0).round() as u8);
            rgba8_data.push((b * 255.0).round() as u8);
            rgba8_data.push(255);
        }

        Ok(Self {
            title,
            size: n,
            rgba8_data,
        })
    }
}

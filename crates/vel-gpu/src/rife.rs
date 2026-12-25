use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;
use sha2::{Digest, Sha256};
use vel_schema::{EngineDiagnostic, VelocityEngine};

use crate::{ExecutionProviderKind, GpuError};

pub const DEFAULT_RIFE_MODEL_ID: &str = "rife-v4.25-lite";
pub const DEFAULT_RIFE_MODEL_URL: &str =
    "https://huggingface.co/latentdivergence/fixflix-rife-lite/resolve/main/rife_v4.25_lite.onnx";
pub const DEFAULT_RIFE_MODEL_SHA256: &str =
    "610b5de57cdcfbcce9914c23e60a1cd357779a6f9582a1bcfcb035f8eb38509b";

pub fn default_rife_model_spec() -> ModelSpec {
    ModelSpec {
        model_id: DEFAULT_RIFE_MODEL_ID.to_string(),
        file_name: "rife_v4.onnx".to_string(),
        download_url: DEFAULT_RIFE_MODEL_URL.to_string(),
        expected_sha256: DEFAULT_RIFE_MODEL_SHA256.to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct ModelSpec {
    pub model_id: String,
    pub file_name: String,
    pub download_url: String,
    pub expected_sha256: String,
}

#[derive(Debug, Clone)]
pub struct ModelBootstrapper {
    models_dir: PathBuf,
}

impl ModelBootstrapper {
    pub fn new(models_dir: impl Into<PathBuf>) -> Self {
        Self {
            models_dir: models_dir.into(),
        }
    }

    pub fn model_path(&self, spec: &ModelSpec) -> PathBuf {
        self.models_dir.join(&spec.file_name)
    }

    pub fn default_model_path(&self) -> PathBuf {
        self.models_dir.join("rife_v4.onnx")
    }

    pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<bool, GpuError> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let actual = format!("{:x}", hasher.finalize());
        Ok(actual.eq_ignore_ascii_case(expected_hex))
    }

    pub async fn ensure_model_file<F>(
        &self,
        spec: &ModelSpec,
        mut on_progress: F,
    ) -> Result<PathBuf, GpuError>
    where
        F: FnMut(u64, u64),
    {
        fs::create_dir_all(&self.models_dir)?;
        let final_path = self.model_path(spec);
        if final_path.is_file() && Self::verify_sha256(&final_path, &spec.expected_sha256)? {
            return Ok(final_path);
        }

        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(60))
            .build()
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?;
        let mut resp = client
            .get(&spec.download_url)
            .send()
            .await
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?;
        if !resp.status().is_success() {
            return Err(GpuError::OnnxRuntime(format!(
                "Model download HTTP error: {}",
                resp.status()
            )));
        }

        let total_bytes = resp.content_length().unwrap_or(0);
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!("{}.tmp.{}.{}", spec.file_name, std::process::id(), seq);
        let tmp_path = self.models_dir.join(tmp_name);
        let write_result = async {
            let mut file = File::create(&tmp_path)?;
            let mut hasher = Sha256::new();
            let mut downloaded = 0u64;

            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?
            {
                file.write_all(&chunk)?;
                hasher.update(&chunk);
                downloaded = downloaded.saturating_add(chunk.len() as u64);
                on_progress(downloaded, total_bytes);
            }
            file.sync_all()?;

            let actual = format!("{:x}", hasher.finalize());
            if !actual.eq_ignore_ascii_case(&spec.expected_sha256) {
                return Err(GpuError::OnnxRuntime(format!(
                    "SHA-256 mismatch for {}: expected {}, got {}",
                    spec.model_id, spec.expected_sha256, actual
                )));
            }

            fs::rename(&tmp_path, &final_path)?;
            Ok(final_path)
        }
        .await;
        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result
    }
}

pub enum RifeBackendState {
    Ready {
        provider: ExecutionProviderKind,
        session: Option<Session>,
        model_path: PathBuf,
        adapter_device_id: i32,
    },
    Fallback {
        engine: VelocityEngine,
        diagnostic: EngineDiagnostic,
    },
}

fn shared_ort_env() -> Result<&'static Environment, GpuError> {
    static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
    match ENV.get_or_init(|| {
        ort::init()
            .with_name("velocity-studio")
            .build()
            .map_err(|err| err.to_string())
    }) {
        Ok(env) => Ok(env),
        Err(err) => Err(GpuError::OnnxRuntime(err.clone())),
    }
}

struct CachedRifePlane {
    key: (u64, u64),
    work_w: u32,
    work_h: u32,
    pad_w: u32,
    pad_h: u32,
    data: Vec<f32>,
}

type RifePairKey = ((u64, u64), (u64, u64), u32, u32);
type RifePairHint = ((u64, u64), (u64, u64));

pub struct RifeEngine {
    state: RifeBackendState,
    preview_scale: f32,
    cached_a: Option<CachedRifePlane>,
    cached_b: Option<CachedRifePlane>,
    rgba_a: Vec<f32>,
    rgba_b: Vec<f32>,
    concat_buf: Vec<f32>,
    concat_pair_key: Option<RifePairKey>,
    last_used: Instant,
}

pub struct Nv12InputFrame<'a> {
    pub key: (u64, u64),
    pub y: &'a [u8],
    pub uv: &'a [u8],
}

#[derive(Clone, Copy)]
struct RifeDims {
    src: (u32, u32),
    work: (u32, u32),
    pad: (u32, u32),
}

impl RifeEngine {
    pub fn load_or_fallback(model_path: Option<&Path>, adapter_device_id: i32) -> Self {
        let Some(path) = model_path else {
            return Self::fallback(EngineDiagnostic::model_missing(DEFAULT_RIFE_MODEL_ID));
        };
        if !path.is_file() {
            return Self::fallback(EngineDiagnostic::model_missing(DEFAULT_RIFE_MODEL_ID));
        }

        match Self::try_init_session(path, adapter_device_id) {
            Ok((session, provider)) => Self {
                state: RifeBackendState::Ready {
                    provider,
                    session: Some(session),
                    model_path: path.to_path_buf(),
                    adapter_device_id,
                },
                preview_scale: 1.0,
                cached_a: None,
                cached_b: None,
                rgba_a: Vec::new(),
                rgba_b: Vec::new(),
                concat_buf: Vec::new(),
                concat_pair_key: None,
                last_used: Instant::now(),
            },
            Err(err) => Self::fallback(EngineDiagnostic::gpu_fallback(format!(
                "RIFE 세션 초기화 실패로 WGSL 광학 흐름 폴백으로 전환합니다: {err}"
            ))),
        }
    }

    pub fn fallback(diagnostic: EngineDiagnostic) -> Self {
        Self {
            state: RifeBackendState::Fallback {
                engine: VelocityEngine::WgslOpticalFlow,
                diagnostic,
            },
            preview_scale: 1.0,
            cached_a: None,
            cached_b: None,
            rgba_a: Vec::new(),
            rgba_b: Vec::new(),
            concat_buf: Vec::new(),
            concat_pair_key: None,
            last_used: Instant::now(),
        }
    }

    pub fn release_if_idle(&mut self, idle: Duration) {
        if self.last_used.elapsed() < idle {
            return;
        }
        if let RifeBackendState::Ready { session, .. } = &mut self.state {
            *session = None;
        }
        self.clear_frame_cache();
        self.rgba_a = Vec::new();
        self.rgba_b = Vec::new();
        self.concat_buf = Vec::new();
    }

    fn ensure_session(&mut self) -> Result<(), GpuError> {
        self.last_used = Instant::now();
        let reloaded = match &self.state {
            RifeBackendState::Ready {
                session: Some(_), ..
            } => return Ok(()),
            RifeBackendState::Ready {
                model_path,
                adapter_device_id,
                ..
            } => Self::try_init_session(model_path, *adapter_device_id),
            RifeBackendState::Fallback { .. } => {
                return Err(GpuError::OnnxRuntime(
                    "RIFE session is in fallback state".to_string(),
                ));
            }
        };
        match reloaded {
            Ok((loaded, _)) => {
                if let RifeBackendState::Ready { session, .. } = &mut self.state {
                    *session = Some(loaded);
                }
                Ok(())
            }
            Err(err) => {
                self.handle_vram_pressure(format!(
                    "RIFE 세션을 다시 열지 못해 WGSL 광학 흐름으로 전환합니다: {err}"
                ));
                Err(err)
            }
        }
    }

    pub fn handle_vram_pressure(&mut self, reason: impl Into<String>) -> EngineDiagnostic {
        let diagnostic = EngineDiagnostic::gpu_fallback(reason.into());
        self.preview_scale = 0.5;
        self.cached_a = None;
        self.cached_b = None;
        self.rgba_a = Vec::new();
        self.rgba_b = Vec::new();
        self.concat_buf.clear();
        self.concat_pair_key = None;
        self.state = RifeBackendState::Fallback {
            engine: VelocityEngine::WgslOpticalFlow,
            diagnostic: diagnostic.clone(),
        };
        diagnostic
    }

    pub fn active_engine(&self) -> VelocityEngine {
        match &self.state {
            RifeBackendState::Ready { .. } => VelocityEngine::RifeV4,
            RifeBackendState::Fallback { engine, .. } => *engine,
        }
    }

    pub fn active_provider(&self) -> Option<ExecutionProviderKind> {
        match &self.state {
            RifeBackendState::Ready { provider, .. } => Some(*provider),
            RifeBackendState::Fallback { .. } => None,
        }
    }

    pub fn diagnostic(&self) -> Option<&EngineDiagnostic> {
        match &self.state {
            RifeBackendState::Ready { .. } => None,
            RifeBackendState::Fallback { diagnostic, .. } => Some(diagnostic),
        }
    }

    pub fn preview_scale(&self) -> f32 {
        self.preview_scale
    }

    pub fn clear_frame_cache(&mut self) {
        self.cached_a = None;
        self.cached_b = None;
        self.concat_pair_key = None;
    }

    fn compute_work_dims(
        &self,
        width: u32,
        height: u32,
        internal_scale: f32,
    ) -> (u32, u32, u32, u32) {
        let safe_internal = if internal_scale.is_finite() {
            internal_scale.clamp(0.5, 1.0)
        } else {
            0.75
        };
        let scale = if width >= 1920 {
            safe_internal * self.preview_scale
        } else {
            self.preview_scale
        };
        let work_w = ((width.clamp(16, 7680) as f32 * scale).round() as u32).clamp(16, 4096);
        let work_h = ((height.clamp(16, 4320) as f32 * scale).round() as u32).clamp(16, 4096);
        let pad_w = work_w.div_ceil(64) * 64;
        let pad_h = work_h.div_ceil(64) * 64;
        (work_w, work_h, pad_w, pad_h)
    }

    pub fn interpolate_nv12(
        &mut self,
        frame_a: Nv12InputFrame<'_>,
        frame_b: Nv12InputFrame<'_>,
        size: (u32, u32),
        phase: f32,
        internal_scale: f32,
    ) -> Result<Vec<u8>, GpuError> {
        self.ensure_session()?;

        let (width, height) = size;
        let (work_w, work_h, pad_w, pad_h) = self.compute_work_dims(width, height, internal_scale);
        let dims = RifeDims {
            src: size,
            work: (work_w, work_h),
            pad: (pad_w, pad_h),
        };
        let matches_dims = |p: &CachedRifePlane| {
            p.work_w == work_w && p.work_h == work_h && p.pad_w == pad_w && p.pad_h == pad_h
        };

        let a_ready = self
            .cached_a
            .as_ref()
            .is_some_and(|p| p.key == frame_a.key && matches_dims(p));
        if !a_ready {
            if self
                .cached_b
                .as_ref()
                .is_some_and(|p| p.key == frame_a.key && matches_dims(p))
            {
                let moved = self.cached_b.take();
                self.cached_a = moved;
            } else {
                let mut buf = self.cached_a.take().map(|p| p.data).unwrap_or_default();
                pack_nv12_to_nchw_padded(frame_a.y, frame_a.uv, dims, &mut buf);
                self.cached_a = Some(CachedRifePlane {
                    key: frame_a.key,
                    work_w,
                    work_h,
                    pad_w,
                    pad_h,
                    data: buf,
                });
            }
        }

        let b_ready = self
            .cached_b
            .as_ref()
            .is_some_and(|p| p.key == frame_b.key && matches_dims(p));
        if !b_ready {
            let mut buf = self.cached_b.take().map(|p| p.data).unwrap_or_default();
            pack_nv12_to_nchw_padded(frame_b.y, frame_b.uv, dims, &mut buf);
            self.cached_b = Some(CachedRifePlane {
                key: frame_b.key,
                work_w,
                work_h,
                pad_w,
                pad_h,
                data: buf,
            });
        }

        let plane_a = self
            .cached_a
            .as_ref()
            .ok_or_else(|| GpuError::OnnxRuntime("RIFE cached plane A missing".to_string()))?
            .data
            .as_slice();
        let plane_b = self
            .cached_b
            .as_ref()
            .ok_or_else(|| GpuError::OnnxRuntime("RIFE cached plane B missing".to_string()))?
            .data
            .as_slice();
        let inferred = run_nchw_session(
            &mut self.state,
            (&mut self.concat_buf, &mut self.concat_pair_key),
            Some((frame_a.key, frame_b.key)),
            (plane_a, plane_b),
            dims,
            phase,
        );

        match inferred {
            Ok(bytes) => Ok(bytes),
            Err(msg) => {
                self.handle_vram_pressure(format!(
                    "RIFE 추론 오류로 WGSL 광학 흐름으로 전환합니다: {msg}"
                ));
                Err(GpuError::OnnxRuntime(msg))
            }
        }
    }

    pub fn interpolate_rgba8(
        &mut self,
        frame_a: &[u8],
        frame_b: &[u8],
        width: u32,
        height: u32,
        phase: f32,
        uhd_internal_scale: f32,
    ) -> Result<Vec<u8>, GpuError> {
        self.ensure_session()?;

        let (work_w, work_h, pad_w, pad_h) =
            self.compute_work_dims(width, height, uhd_internal_scale);
        let dims = RifeDims {
            src: (width, height),
            work: (work_w, work_h),
            pad: (pad_w, pad_h),
        };
        pack_rgba_to_nchw_padded(frame_a, dims, &mut self.rgba_a);
        pack_rgba_to_nchw_padded(frame_b, dims, &mut self.rgba_b);

        let inferred = run_nchw_session(
            &mut self.state,
            (&mut self.concat_buf, &mut self.concat_pair_key),
            None,
            (&self.rgba_a, &self.rgba_b),
            dims,
            phase,
        );

        match inferred {
            Ok(bytes) => Ok(bytes),
            Err(msg) => {
                self.handle_vram_pressure(format!(
                    "RIFE 추론 오류로 WGSL 광학 흐름으로 전환합니다: {msg}"
                ));
                Err(GpuError::OnnxRuntime(msg))
            }
        }
    }

    fn try_init_session(
        model_path: &Path,
        adapter_device_id: i32,
    ) -> Result<(Session, ExecutionProviderKind), GpuError> {
        let env = shared_ort_env()?;

        let (providers, chosen) = build_platform_execution_providers(adapter_device_id);
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(4);
        let session = Session::builder(env)
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?
            .with_memory_pattern(false)
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?
            .with_intra_threads(threads)
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?
            .with_execution_providers(providers)
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?
            .commit_from_file(model_path)
            .map_err(|err| GpuError::OnnxRuntime(err.to_string()))?;

        Ok((session, chosen))
    }
}

fn run_nchw_session(
    state: &mut RifeBackendState,
    concat: (&mut Vec<f32>, &mut Option<RifePairKey>),
    pair_hint: Option<RifePairHint>,
    planes: (&[f32], &[f32]),
    dims: RifeDims,
    phase: f32,
) -> Result<Vec<u8>, String> {
    let (concat_buf, concat_pair_key) = concat;
    let (t0, t1) = planes;
    let (dst_w, dst_h) = dims.src;
    let (work_w, work_h) = dims.work;
    let (pad_w, pad_h) = dims.pad;
    let RifeBackendState::Ready {
        session: Some(session),
        ..
    } = state
    else {
        return Err("RIFE session is in fallback state".to_string());
    };

    let input_names: Vec<String> = session
        .inputs()
        .iter()
        .map(|i| i.name().to_string())
        .collect();
    let clamped_phase = if phase.is_finite() {
        phase.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let phase_arr = [clamped_phase];
    let target_key = pair_hint.map(|(ka, kb)| (ka, kb, pad_w, pad_h));

    let run_result = match input_names.len() {
        3 => {
            let img0 = TensorRef::<f32>::from_array_view((
                [1usize, 3, pad_h as usize, pad_w as usize],
                t0,
            ))
            .map_err(|err| err.to_string())?;
            let img1 = TensorRef::<f32>::from_array_view((
                [1usize, 3, pad_h as usize, pad_w as usize],
                t1,
            ))
            .map_err(|err| err.to_string())?;
            let tt = TensorRef::<f32>::from_array_view(([1usize], phase_arr.as_slice()))
                .map_err(|err| err.to_string())?;
            session.run(ort::inputs![
                input_names[0].as_str() => img0,
                input_names[1].as_str() => img1,
                input_names[2].as_str() => tt,
            ])
        }
        2 => {
            let expected_len = t0.len() + t1.len();
            let cache_hit = target_key.is_some()
                && *concat_pair_key == target_key
                && concat_buf.len() == expected_len;
            if !cache_hit {
                concat_buf.clear();
                concat_buf.reserve(expected_len);
                concat_buf.extend_from_slice(t0);
                concat_buf.extend_from_slice(t1);
                *concat_pair_key = target_key;
            }
            let imgs = TensorRef::<f32>::from_array_view((
                [1usize, 6, pad_h as usize, pad_w as usize],
                concat_buf.as_slice(),
            ))
            .map_err(|err| err.to_string())?;
            let tt = TensorRef::<f32>::from_array_view(([1usize], phase_arr.as_slice()))
                .map_err(|err| err.to_string())?;
            session.run(ort::inputs![
                input_names[0].as_str() => imgs,
                input_names[1].as_str() => tt,
            ])
        }
        1 => {
            let plane = (pad_w * pad_h) as usize;
            let expected_len = t0.len() + t1.len() + plane;
            let cache_hit = target_key.is_some()
                && *concat_pair_key == target_key
                && concat_buf.len() == expected_len;
            if cache_hit {
                concat_buf[t0.len() + t1.len()..expected_len].fill(clamped_phase);
            } else {
                concat_buf.clear();
                concat_buf.reserve(expected_len);
                concat_buf.extend_from_slice(t0);
                concat_buf.extend_from_slice(t1);
                concat_buf.resize(expected_len, clamped_phase);
                *concat_pair_key = target_key;
            }
            let tensor = TensorRef::<f32>::from_array_view((
                [1usize, 7, pad_h as usize, pad_w as usize],
                concat_buf.as_slice(),
            ))
            .map_err(|err| err.to_string())?;
            session.run(ort::inputs![input_names[0].as_str() => tensor])
        }
        n => {
            return Err(format!("Unsupported RIFE ONNX input count: {n}"));
        }
    };

    match run_result {
        Ok(outputs) => {
            let Some((_, first_output)) = outputs.iter().next() else {
                return Err("RIFE ONNX model returned 0 outputs".to_string());
            };
            let (shape, data) = first_output
                .try_extract_tensor::<f32>()
                .map_err(|err| err.to_string())?;
            let (out_h, out_w) = if shape.len() == 4 {
                (
                    shape[2].clamp(1, 16_384) as u32,
                    shape[3].clamp(1, 16_384) as u32,
                )
            } else {
                (pad_h, pad_w)
            };
            Ok(unpack_nchw_to_rgba8(
                data,
                work_w.min(out_w),
                work_h.min(out_h),
                out_w,
                out_h,
                dst_w,
                dst_h,
            ))
        }
        Err(err) => Err(err.to_string()),
    }
}

fn pack_nv12_to_nchw_padded(y_plane: &[u8], uv_plane: &[u8], dims: RifeDims, out: &mut Vec<f32>) {
    let (sw, sh) = dims.src;
    let (dw, dh) = dims.work;
    let (pad_w, pad_h) = dims.pad;
    let plane = (pad_w * pad_h) as usize;
    out.resize(plane * 3, 0.0);
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || y_plane.len() < sw as usize {
        return;
    }
    let (r_plane, gb_planes) = out.split_at_mut(plane);
    let (g_plane, b_plane) = gb_planes.split_at_mut(plane);

    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let dw_u = dw as usize;
    let dh_u = dh as usize;
    let pw_u = pad_w as usize;
    let ph_u = pad_h as usize;
    let uv_row_bytes = (sw_u.div_ceil(2) * 2).max(2);
    let y_rows = (y_plane.len() / sw_u).max(1);
    let uv_rows = uv_plane.len() / uv_row_bytes;
    let max_y_row = sh_u.min(y_rows).saturating_sub(1);
    let max_uv_row = uv_rows.saturating_sub(1);

    let y_scale = 1.0f32 / 219.0;
    let uv_scale = 1.0f32 / 224.0;
    let read_uv = |row_idx: usize, x: usize| -> (f32, f32) {
        if uv_rows == 0 {
            return (0.0, 0.0);
        }
        let base = row_idx.min(max_uv_row) * uv_row_bytes;
        let u_idx = ((x >> 1) << 1).min(uv_row_bytes - 2);
        let cb = (f32::from(uv_plane[base + u_idx]) - 128.0) * uv_scale;
        let cr = (f32::from(uv_plane[base + u_idx + 1]) - 128.0) * uv_scale;
        (cb, cr)
    };

    if dw == sw && dh == sh {
        for y in 0..dh_u {
            let yr = y.min(max_y_row);
            let y_row = &y_plane[yr * sw_u..(yr + 1) * sw_u];
            let dst_base = y * pw_u;
            for (x, &y_val) in y_row.iter().enumerate().take(dw_u) {
                let yy = (f32::from(y_val) - 16.0) * y_scale;
                let (cb, cr) = read_uv(y >> 1, x);
                let dst = dst_base + x;
                r_plane[dst] = (yy + 1.5748 * cr).clamp(0.0, 1.0);
                g_plane[dst] = (yy - 0.187324 * cb - 0.468124 * cr).clamp(0.0, 1.0);
                b_plane[dst] = (yy + 1.8556 * cb).clamp(0.0, 1.0);
            }
            if pw_u > dw_u {
                let lr = r_plane[dst_base + dw_u - 1];
                let lg = g_plane[dst_base + dw_u - 1];
                let lb = b_plane[dst_base + dw_u - 1];
                r_plane[dst_base + dw_u..dst_base + pw_u].fill(lr);
                g_plane[dst_base + dw_u..dst_base + pw_u].fill(lg);
                b_plane[dst_base + dw_u..dst_base + pw_u].fill(lb);
            }
        }
    } else {
        let sx_scale = sw as f32 / dw.max(1) as f32;
        let sy_scale = sh as f32 / dh.max(1) as f32;
        let mut x0_map = Vec::with_capacity(dw_u);
        let mut x1_map = Vec::with_capacity(dw_u);
        let mut wx_map = Vec::with_capacity(dw_u);
        let max_sx = sw_u.saturating_sub(1);
        for x in 0..dw_u {
            let fx = ((x as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, max_sx as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(max_sx);
            x0_map.push(x0);
            x1_map.push(x1);
            wx_map.push(fx - x0 as f32);
        }
        for y in 0..dh_u {
            let fy = ((y as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, max_y_row as f32);
            let y0 = (fy.floor() as usize).min(max_y_row);
            let y1 = (y0 + 1).min(max_y_row);
            let wy = fy - y0 as f32;
            let y_row0 = &y_plane[y0 * sw_u..(y0 + 1) * sw_u];
            let y_row1 = &y_plane[y1 * sw_u..(y1 + 1) * sw_u];
            let dst_base = y * pw_u;
            for x in 0..dw_u {
                let x0 = x0_map[x];
                let x1 = x1_map[x];
                let wx = wx_map[x];
                let top =
                    f32::from(y_row0[x0]) + (f32::from(y_row0[x1]) - f32::from(y_row0[x0])) * wx;
                let bot =
                    f32::from(y_row1[x0]) + (f32::from(y_row1[x1]) - f32::from(y_row1[x0])) * wx;
                let yy = (top + (bot - top) * wy - 16.0) * y_scale;
                let (cb, cr) = read_uv(y0 >> 1, x0);
                let dst = dst_base + x;
                r_plane[dst] = (yy + 1.5748 * cr).clamp(0.0, 1.0);
                g_plane[dst] = (yy - 0.187324 * cb - 0.468124 * cr).clamp(0.0, 1.0);
                b_plane[dst] = (yy + 1.8556 * cb).clamp(0.0, 1.0);
            }
            if pw_u > dw_u {
                let lr = r_plane[dst_base + dw_u - 1];
                let lg = g_plane[dst_base + dw_u - 1];
                let lb = b_plane[dst_base + dw_u - 1];
                r_plane[dst_base + dw_u..dst_base + pw_u].fill(lr);
                g_plane[dst_base + dw_u..dst_base + pw_u].fill(lg);
                b_plane[dst_base + dw_u..dst_base + pw_u].fill(lb);
            }
        }
    }

    if ph_u > dh_u && dh_u > 0 {
        let last_row_start = (dh_u - 1) * pw_u;
        for y in dh_u..ph_u {
            let dst_start = y * pw_u;
            r_plane.copy_within(last_row_start..last_row_start + pw_u, dst_start);
            g_plane.copy_within(last_row_start..last_row_start + pw_u, dst_start);
            b_plane.copy_within(last_row_start..last_row_start + pw_u, dst_start);
        }
    }
}

fn pack_rgba_to_nchw_padded(rgba: &[u8], dims: RifeDims, out: &mut Vec<f32>) {
    let (sw, sh) = dims.src;
    let (dw, dh) = dims.work;
    let (pad_w, pad_h) = dims.pad;
    let plane = (pad_w * pad_h) as usize;
    out.resize(plane * 3, 0.0);
    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let dw_u = dw as usize;
    let dh_u = dh as usize;
    let row_bytes = sw_u.saturating_mul(4);
    if sw_u == 0 || sh_u == 0 || dw_u == 0 || dh_u == 0 || row_bytes == 0 || rgba.len() < row_bytes
    {
        return;
    }
    let (r_plane, gb_planes) = out.split_at_mut(plane);
    let (g_plane, b_plane) = gb_planes.split_at_mut(plane);

    let pw_u = pad_w as usize;
    let ph_u = pad_h as usize;
    let avail_rows = rgba.len() / row_bytes;
    let max_sy = sh_u.min(avail_rows).saturating_sub(1);
    let inv_255 = 1.0f32 / 255.0;

    if dw == sw && dh == sh {
        for y in 0..dh_u {
            let yr = y.min(max_sy);
            let src_row = &rgba[yr * row_bytes..(yr + 1) * row_bytes];
            let dst_base = y * pw_u;
            for x in 0..dw_u {
                let s = x * 4;
                let dst = dst_base + x;
                r_plane[dst] = f32::from(src_row[s]) * inv_255;
                g_plane[dst] = f32::from(src_row[s + 1]) * inv_255;
                b_plane[dst] = f32::from(src_row[s + 2]) * inv_255;
            }
            if pw_u > dw_u {
                let lr = r_plane[dst_base + dw_u - 1];
                let lg = g_plane[dst_base + dw_u - 1];
                let lb = b_plane[dst_base + dw_u - 1];
                r_plane[dst_base + dw_u..dst_base + pw_u].fill(lr);
                g_plane[dst_base + dw_u..dst_base + pw_u].fill(lg);
                b_plane[dst_base + dw_u..dst_base + pw_u].fill(lb);
            }
        }
    } else {
        let sx_scale = sw as f32 / dw.max(1) as f32;
        let sy_scale = sh as f32 / dh.max(1) as f32;
        let max_sx = sw_u.saturating_sub(1);
        let mut x0_map = Vec::with_capacity(dw_u);
        let mut x1_map = Vec::with_capacity(dw_u);
        let mut wx_map = Vec::with_capacity(dw_u);
        for x in 0..dw_u {
            let fx = ((x as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, max_sx as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(max_sx);
            x0_map.push(x0 * 4);
            x1_map.push(x1 * 4);
            wx_map.push(fx - x0 as f32);
        }
        for y in 0..dh_u {
            let fy = ((y as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, max_sy as f32);
            let y0 = (fy.floor() as usize).min(max_sy);
            let y1 = (y0 + 1).min(max_sy);
            let wy = fy - y0 as f32;
            let row0 = &rgba[y0 * row_bytes..(y0 + 1) * row_bytes];
            let row1 = &rgba[y1 * row_bytes..(y1 + 1) * row_bytes];
            let dst_base = y * pw_u;
            for x in 0..dw_u {
                let i0 = x0_map[x];
                let i1 = x1_map[x];
                let wx = wx_map[x];
                let dst = dst_base + x;
                let r_top = f32::from(row0[i0]) + (f32::from(row0[i1]) - f32::from(row0[i0])) * wx;
                let r_bot = f32::from(row1[i0]) + (f32::from(row1[i1]) - f32::from(row1[i0])) * wx;
                let g_top = f32::from(row0[i0 + 1])
                    + (f32::from(row0[i1 + 1]) - f32::from(row0[i0 + 1])) * wx;
                let g_bot = f32::from(row1[i0 + 1])
                    + (f32::from(row1[i1 + 1]) - f32::from(row1[i0 + 1])) * wx;
                let b_top = f32::from(row0[i0 + 2])
                    + (f32::from(row0[i1 + 2]) - f32::from(row0[i0 + 2])) * wx;
                let b_bot = f32::from(row1[i0 + 2])
                    + (f32::from(row1[i1 + 2]) - f32::from(row1[i0 + 2])) * wx;
                r_plane[dst] = (r_top + (r_bot - r_top) * wy) * inv_255;
                g_plane[dst] = (g_top + (g_bot - g_top) * wy) * inv_255;
                b_plane[dst] = (b_top + (b_bot - b_top) * wy) * inv_255;
            }
            if pw_u > dw_u {
                let lr = r_plane[dst_base + dw_u - 1];
                let lg = g_plane[dst_base + dw_u - 1];
                let lb = b_plane[dst_base + dw_u - 1];
                r_plane[dst_base + dw_u..dst_base + pw_u].fill(lr);
                g_plane[dst_base + dw_u..dst_base + pw_u].fill(lg);
                b_plane[dst_base + dw_u..dst_base + pw_u].fill(lb);
            }
        }
    }

    if ph_u > dh_u && dh_u > 0 {
        let last_row_start = (dh_u - 1) * pw_u;
        for y in dh_u..ph_u {
            let dst_start = y * pw_u;
            r_plane.copy_within(last_row_start..last_row_start + pw_u, dst_start);
            g_plane.copy_within(last_row_start..last_row_start + pw_u, dst_start);
            b_plane.copy_within(last_row_start..last_row_start + pw_u, dst_start);
        }
    }
}

fn unpack_nchw_to_rgba8(
    data: &[f32],
    work_w: u32,
    work_h: u32,
    pad_w: u32,
    pad_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let plane = (pad_w as usize).saturating_mul(pad_h as usize);
    let dw_u = dst_w as usize;
    let dh_u = dst_h as usize;
    let total_bytes = dw_u.saturating_mul(dh_u).saturating_mul(4);
    let mut out = vec![255u8; total_bytes];
    if plane == 0
        || dw_u == 0
        || dh_u == 0
        || work_w == 0
        || work_h == 0
        || data.len() < plane.saturating_mul(3)
    {
        return out;
    }
    let r_plane = &data[..plane];
    let g_plane = &data[plane..plane * 2];
    let b_plane = &data[plane * 2..plane * 3];
    let pw_u = pad_w as usize;

    let to_u8 = |v: f32| {
        if v.is_finite() {
            (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        } else {
            0
        }
    };
    let clean = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };

    if work_w == dst_w && work_h == dst_h && dh_u <= pad_h as usize && dw_u <= pw_u {
        for y in 0..dh_u {
            let src_base = y * pw_u;
            let dst_row = &mut out[y * dw_u * 4..(y + 1) * dw_u * 4];
            for x in 0..dw_u {
                let s = src_base + x;
                let d = x * 4;
                dst_row[d] = to_u8(r_plane[s]);
                dst_row[d + 1] = to_u8(g_plane[s]);
                dst_row[d + 2] = to_u8(b_plane[s]);
                dst_row[d + 3] = 255;
            }
        }
        return out;
    }

    let ww_u = work_w.min(pad_w) as usize;
    let wh_u = work_h.min(pad_h) as usize;
    let max_sx = ww_u.saturating_sub(1);
    let max_sy = wh_u.saturating_sub(1);
    let sx_scale = ww_u as f32 / dst_w.max(1) as f32;
    let sy_scale = wh_u as f32 / dst_h.max(1) as f32;

    let mut x0_map = Vec::with_capacity(dw_u);
    let mut x1_map = Vec::with_capacity(dw_u);
    let mut wx_map = Vec::with_capacity(dw_u);
    for x in 0..dw_u {
        let fx = ((x as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, max_sx as f32);
        let x0 = fx.floor() as usize;
        let x1 = (x0 + 1).min(max_sx);
        x0_map.push(x0);
        x1_map.push(x1);
        wx_map.push(fx - x0 as f32);
    }

    for y in 0..dh_u {
        let fy = ((y as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, max_sy as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(max_sy);
        let wy = fy - y0 as f32;
        let row0 = y0 * pw_u;
        let row1 = y1 * pw_u;
        let dst_row = &mut out[y * dw_u * 4..(y + 1) * dw_u * 4];
        for x in 0..dw_u {
            let x0 = x0_map[x];
            let x1 = x1_map[x];
            let wx = wx_map[x];
            let i00 = row0 + x0;
            let i10 = row0 + x1;
            let i01 = row1 + x0;
            let i11 = row1 + x1;
            let r_top = clean(r_plane[i00]) + (clean(r_plane[i10]) - clean(r_plane[i00])) * wx;
            let r_bot = clean(r_plane[i01]) + (clean(r_plane[i11]) - clean(r_plane[i01])) * wx;
            let g_top = clean(g_plane[i00]) + (clean(g_plane[i10]) - clean(g_plane[i00])) * wx;
            let g_bot = clean(g_plane[i01]) + (clean(g_plane[i11]) - clean(g_plane[i01])) * wx;
            let b_top = clean(b_plane[i00]) + (clean(b_plane[i10]) - clean(b_plane[i00])) * wx;
            let b_bot = clean(b_plane[i01]) + (clean(b_plane[i11]) - clean(b_plane[i01])) * wx;
            let d = x * 4;
            dst_row[d] = to_u8(r_top + (r_bot - r_top) * wy);
            dst_row[d + 1] = to_u8(g_top + (g_bot - g_top) * wy);
            dst_row[d + 2] = to_u8(b_top + (b_bot - b_top) * wy);
            dst_row[d + 3] = 255;
        }
    }
    out
}

fn build_platform_execution_providers(
    _adapter_device_id: i32,
) -> (
    Vec<ort::ep::ExecutionProviderDispatch>,
    ExecutionProviderKind,
) {
    #[cfg(target_os = "macos")]
    {
        let coreml = ort::ep::CoreML::default()
            .with_compute_units(ort::ep::coreml::ComputeUnits::CPUAndGPU)
            .build();
        let cpu = ort::ep::CPU::default().build();
        (vec![coreml, cpu], ExecutionProviderKind::CoreMlCpuAndGpu)
    }

    #[cfg(target_os = "windows")]
    {
        let mut providers = Vec::new();
        let mut chosen = ExecutionProviderKind::DirectMl;

        if dll_available("onnxruntime_providers_tensorrt.dll") {
            providers.push(
                ort::ep::TensorRT::default()
                    .with_device_id(_adapter_device_id)
                    .build(),
            );
            chosen = ExecutionProviderKind::TensorRt;
        }
        if dll_available("onnxruntime_providers_cuda.dll") {
            providers.push(
                ort::ep::CUDA::default()
                    .with_device_id(_adapter_device_id)
                    .build(),
            );
            if chosen == ExecutionProviderKind::DirectMl {
                chosen = ExecutionProviderKind::Cuda;
            }
        }
        providers.push(
            ort::ep::DirectML::default()
                .with_device_id(_adapter_device_id)
                .build(),
        );
        providers.push(ort::ep::CPU::default().build());
        (providers, chosen)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        (
            vec![ort::ep::CPU::default().build()],
            ExecutionProviderKind::Cpu,
        )
    }
}

#[cfg(target_os = "windows")]
fn dll_available(dll_name: &str) -> bool {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && dir.join(dll_name).is_file()
    {
        return true;
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for entry in std::env::split_paths(&path_var) {
            if entry.join(dll_name).is_file() {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpack_nchw_sanitizes_nan_and_inf_in_direct_and_scaled_paths() {
        let mut planes = vec![0.5f32; 3 * 4 * 4];
        planes[0] = f32::NAN;
        planes[1] = f32::INFINITY;
        planes[2] = f32::NEG_INFINITY;
        let direct = unpack_nchw_to_rgba8(&planes, 4, 4, 4, 4, 4, 4);
        assert_eq!(direct.len(), 4 * 4 * 4);
        assert_eq!(direct[0], 0);
        assert_eq!(direct[4], 0);
        assert_eq!(direct[8], 0);
        assert_eq!(direct[12], 128);

        let scaled = unpack_nchw_to_rgba8(&planes, 4, 4, 4, 4, 6, 6);
        assert_eq!(scaled.len(), 6 * 6 * 4);
        assert!(scaled.iter().skip(3).step_by(4).all(|&a| a == 255));

        let oversized_work = unpack_nchw_to_rgba8(&planes, 16, 16, 4, 4, 6, 6);
        assert_eq!(oversized_work.len(), 6 * 6 * 4);
    }
}

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use bytemuck::{Pod, Zeroable};
use vel_schema::{LayerBlendMode, LutConfig, MotionBlurConfig};
use wgpu::{
    AddressMode, BindGroupEntry, BindingResource, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePass, ComputePassDescriptor, ComputePipeline,
    ComputePipelineDescriptor, Extent3d, FilterMode, MapMode, Origin3d, PollType, Sampler,
    SamplerDescriptor, ShaderModuleDescriptor, ShaderSource, TexelCopyBufferInfo,
    TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect, TextureDescriptor,
    TextureDimension, TextureFormat, TextureUsages, TextureView, TextureViewDescriptor,
};

use crate::context::GpuContext;
use crate::impact::EvaluatedImpactState;
use crate::lut::CubeLut3D;
use crate::presenter::{ClampedScissorRect, compute_aspect_fit_rect};
use crate::timer::GpuTimer;
use crate::{GpuError, LINEAR_WORKING_FORMAT};

const MAX_LAYER_RESOLUTIONS: usize = 2;
const MAX_GPU_SUBFRAMES: usize = 12;
const LUMA_LEVELS: usize = 3;
const GLOW_LEVELS: usize = 4;
const LAYER_BYTES_PER_PIXEL: u64 = 73;
const POST_BYTES_PER_PIXEL: u64 = 23;
const CANVAS_BYTES_PER_PIXEL: u64 = 16;

#[derive(Debug, Clone, Copy)]
pub struct SubframeNv12<'a> {
    pub y_plane: &'a [u8],
    pub uv_plane: &'a [u8],
    pub weight: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SubframeAccumUniform {
    width: u32,
    height: u32,
    count: u32,
    _pad0: u32,
    weights: [f32; 12],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FlowParamsUniform {
    width: u32,
    height: u32,
    phase: f32,
    is_scene_cut: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct HudMaskUniform {
    width: u32,
    height: u32,
    enabled: u32,
    zone_count: u32,
    static_threshold: f32,
    feather_px: f32,
    _pad0: f32,
    _pad1: f32,
    zones: [[f32; 4]; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RsmbUniform {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    enabled: u32,
    samples: u32,
    is_scene_cut: u32,
    fit_samples_to_motion: u32,
    shutter_scale: f32,
    sensitivity: f32,
    _pad1: f32,
    _pad2: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ImpactUniform {
    width: u32,
    height: u32,
    mirror_edges: u32,
    glow_enabled: u32,
    zoom_scale: f32,
    anchor_x: f32,
    anchor_y: f32,
    shake_x_px: f32,
    shake_y_px: f32,
    shake_rot_rad: f32,
    rgb_amount_px: f32,
    rgb_falloff: f32,
    glow_threshold: f32,
    glow_intensity: f32,
    glow_radius: f32,
    rgb_angle_rad: f32,
    flash_exposure_gain: f32,
    flash_contrast: f32,
    flash_desaturate: f32,
    radial_blur_amount: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DepthSegUniform {
    width: u32,
    height: u32,
    depth_enabled: u32,
    fg_enabled: u32,
    protect_hud: u32,
    has_external_map: u32,
    scan_progress: f32,
    scan_width: f32,
    scan_intensity: f32,
    bokeh_radius_px: f32,
    focal_depth: f32,
    fog_density: f32,
    scan_color_r: f32,
    scan_color_g: f32,
    scan_color_b: f32,
    rim_width_px: f32,
    fog_color_r: f32,
    fog_color_g: f32,
    fog_color_b: f32,
    rim_intensity: f32,
    rim_color_r: f32,
    rim_color_g: f32,
    rim_color_b: f32,
    bg_desaturate: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LutUniform {
    enabled: u32,
    intensity: f32,
    size: f32,
    _pad0: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CompositeUniform {
    opacity: f32,
    blend_mode: u32,
    clear_base: u32,
    is_placed: u32,
    fit_origin: [f32; 2],
    fit_size: [f32; 2],
    offset: [f32; 2],
    rotation: [f32; 2],
    crop_min: [f32; 2],
    crop_max: [f32; 2],
    scale: f32,
    gain: f32,
    smear_px: f32,
    glitch: f32,
    glitch_seed: f32,
    smear_y_px: f32,
    radial_blur: f32,
    flash_white: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerPlacement {
    pub offset: [f32; 2],
    pub scale: f32,
    pub rotation_rad: f32,
    pub crop_min: [f32; 2],
    pub crop_max: [f32; 2],
    pub gain: f32,
    pub smear: f32,
    pub smear_y: f32,
    pub radial_blur: f32,
    pub flash_white: f32,
    pub glitch: f32,
    pub glitch_seed: f32,
}

impl Default for LayerPlacement {
    fn default() -> Self {
        Self {
            offset: [0.0; 2],
            scale: 1.0,
            rotation_rad: 0.0,
            crop_min: [0.0; 2],
            crop_max: [1.0; 2],
            gain: 1.0,
            smear: 0.0,
            smear_y: 0.0,
            radial_blur: 0.0,
            flash_white: 0.0,
            glitch: 0.0,
            glitch_seed: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameRenderParams {
    pub width: u32,
    pub height: u32,
    pub phase: f32,
    pub is_scene_cut: bool,
    pub motion_blur: MotionBlurConfig,
    pub impact: EvaluatedImpactState,
}

#[derive(Debug, Clone)]
pub struct RenderedFrameOutput {
    pub width: u32,
    pub height: u32,
    pub rgba8_srgb: Vec<u8>,
    pub non_finite_linear_pixels: usize,
}

#[derive(PartialEq, Eq)]
struct CachedPairFlow {
    key: (u64, u64),
    is_nv12: bool,
    fast_preview: bool,
    blend_only: bool,
    hud_enabled: bool,
    hud_threshold_bits: u32,
    hud_zone_count: usize,
    hud_zones_bits: [[u32; 4]; 8],
}

struct PostTargets {
    width: u32,
    height: u32,
    impacted: Texture,
    glow: [Texture; GLOW_LEVELS],
    composited: Texture,
    output_srgb: Texture,
    impact_uniform_buf: wgpu::Buffer,
    lut_uniform_buf: wgpu::Buffer,
}

struct CanvasTargets {
    accum: [Texture; 2],
    accum_index: usize,
    has_content: bool,
    comp_uniform_buf: wgpu::Buffer,
    post: PostTargets,
}

struct PendingReadback {
    buffer: wgpu::Buffer,
    mapped: Receiver<Result<(), wgpu::BufferAsyncError>>,
    submission: Option<wgpu::SubmissionIndex>,
    row_bytes: u32,
    padded_row: u32,
    height: u32,
}

#[derive(Clone, Copy)]
struct LoadedFrame {
    id: u64,
    is_nv12: bool,
    has_luma: bool,
}

struct FrameTargets {
    loaded: Option<LoadedFrame>,
    src_rgba: Texture,
    src_nv12_y: Texture,
    src_nv12_uv: Texture,
    linear: Texture,
    luma: [Texture; LUMA_LEVELS],
}

struct ResolutionTargets {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    frames: [FrameTargets; 2],
    stale_frames: [bool; 2],
    flow_l2: Texture,
    flow_l1: Texture,
    raw_flow: Texture,
    masked_flow: Texture,
    interpolated: Texture,
    tile_max: Texture,
    neighbor_max: Texture,
    blurred: Texture,
    depth_composited: Texture,
    flow_uniform_buf: wgpu::Buffer,
    hud_uniform_buf: wgpu::Buffer,
    rsmb_uniform_buf: wgpu::Buffer,
    depth_uniform_buf: wgpu::Buffer,
    cached_pair_flow: Option<CachedPairFlow>,
    post: PostTargets,
}

struct SubframeTargets {
    width: u32,
    height: u32,
    y_array: Texture,
    uv_array: Texture,
    uniform_buf: wgpu::Buffer,
}

pub struct LinearRenderGraph {
    ctx: Arc<GpuContext>,
    rgba8_to_linear: ComputePipeline,
    nv12_to_linear: ComputePipeline,
    rgba8_to_linear_luma: ComputePipeline,
    nv12_to_linear_luma: ComputePipeline,
    subframe_accum_nv12: ComputePipeline,
    subframe_accum_nv12_luma: ComputePipeline,
    downsample_2x: ComputePipeline,
    estimate_flow_l2: ComputePipeline,
    estimate_flow_l1: ComputePipeline,
    estimate_flow_l0: ComputePipeline,
    upsample_flow_2x: ComputePipeline,
    apply_hud_mask: ComputePipeline,
    warp_interpolate: ComputePipeline,
    rsmb_neighbor_max: ComputePipeline,
    rsmb_gather_blur: ComputePipeline,
    depth_segment_composite: ComputePipeline,
    impact_transform: ComputePipeline,
    kawase_down: ComputePipeline,
    kawase_composite: ComputePipeline,
    composite_layer: ComputePipeline,
    linear_to_srgb: ComputePipeline,
    lut_texture: Texture,
    lut_sampler: Sampler,
    depth_mask_texture: Texture,
    has_external_depth_mask: bool,
    lut_size: u32,
    lut_enabled: bool,
    lut_loaded: bool,
    lut_intensity: f32,
    lut_cached_path: Option<String>,
    fast_preview: bool,
    blend_only_interp: bool,
    source_pair_hint: Option<(u64, u64)>,
    layer_placement: LayerPlacement,
    timer: Option<GpuTimer>,
    targets: Vec<ResolutionTargets>,
    subframes: Option<SubframeTargets>,
    canvas: Option<CanvasTargets>,
    output_on_canvas: bool,
    readbacks: VecDeque<PendingReadback>,
    idle_readback_buffers: Vec<wgpu::Buffer>,
}

impl LinearRenderGraph {
    pub fn new(ctx: Arc<GpuContext>) -> Self {
        let device = &ctx.device;

        let yuv_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("yuv_to_linear"),
            source: ShaderSource::Wgsl(include_str!("../shaders/yuv_to_linear.wgsl").into()),
        });
        let sub_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("subframe_accum"),
            source: ShaderSource::Wgsl(include_str!("../shaders/subframe_accum.wgsl").into()),
        });
        let flow_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("optical_flow_pyramid"),
            source: ShaderSource::Wgsl(include_str!("../shaders/optical_flow_pyramid.wgsl").into()),
        });
        let hud_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("hud_mask"),
            source: ShaderSource::Wgsl(include_str!("../shaders/hud_mask.wgsl").into()),
        });
        let rsmb_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("rsmb_tile_blur"),
            source: ShaderSource::Wgsl(include_str!("../shaders/rsmb_tile_blur.wgsl").into()),
        });
        let depth_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("depth_segment_fx"),
            source: ShaderSource::Wgsl(include_str!("../shaders/depth_segment_fx.wgsl").into()),
        });
        let impact_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("impact_fx"),
            source: ShaderSource::Wgsl(include_str!("../shaders/impact_fx.wgsl").into()),
        });
        let comp_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("layer_composite"),
            source: ShaderSource::Wgsl(include_str!("../shaders/layer_composite.wgsl").into()),
        });
        let out_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("output_transform"),
            source: ShaderSource::Wgsl(include_str!("../shaders/output_transform.wgsl").into()),
        });

        let make_cp = |label, module, entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let identity_lut = CubeLut3D::identity(2);
        let lut_texture = create_lut_texture_3d(device, &ctx.queue, &identity_lut);
        let depth_mask_texture = create_tex(
            device,
            "vel-depth-mask-dummy",
            2,
            2,
            TextureFormat::Rg8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        let lut_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("vel-lut-3d-sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        Self {
            rgba8_to_linear: make_cp("rgba8_to_linear", &yuv_mod, "rgba8_to_linear"),
            nv12_to_linear: make_cp("nv12_to_linear", &yuv_mod, "nv12_to_linear"),
            rgba8_to_linear_luma: make_cp("rgba8_to_linear_luma", &yuv_mod, "rgba8_to_linear_luma"),
            nv12_to_linear_luma: make_cp("nv12_to_linear_luma", &yuv_mod, "nv12_to_linear_luma"),
            subframe_accum_nv12: make_cp("subframe_accum_nv12", &sub_mod, "subframe_accum_nv12"),
            subframe_accum_nv12_luma: make_cp(
                "subframe_accum_nv12_luma",
                &sub_mod,
                "subframe_accum_nv12_luma",
            ),
            downsample_2x: make_cp("downsample_2x", &flow_mod, "downsample_2x"),
            estimate_flow_l2: make_cp("estimate_flow_l2", &flow_mod, "estimate_flow_l2"),
            estimate_flow_l1: make_cp("estimate_flow_l1", &flow_mod, "estimate_flow_l1"),
            estimate_flow_l0: make_cp("estimate_flow_l0", &flow_mod, "estimate_flow_l0"),
            upsample_flow_2x: make_cp("upsample_flow_2x", &flow_mod, "upsample_flow_2x"),
            apply_hud_mask: make_cp("apply_hud_mask", &hud_mod, "apply_hud_mask"),
            warp_interpolate: make_cp("warp_interpolate", &flow_mod, "warp_interpolate"),
            rsmb_neighbor_max: make_cp("rsmb_neighbor_max", &rsmb_mod, "neighbor_max"),
            rsmb_gather_blur: make_cp("rsmb_gather_blur", &rsmb_mod, "gather_blur"),
            depth_segment_composite: make_cp(
                "depth_segment_composite",
                &depth_mod,
                "depth_segment_composite",
            ),
            impact_transform: make_cp("impact_transform", &impact_mod, "impact_transform"),
            kawase_down: make_cp("kawase_down", &impact_mod, "kawase_down"),
            kawase_composite: make_cp("kawase_composite", &impact_mod, "kawase_composite"),
            composite_layer: make_cp("composite_layer", &comp_mod, "composite_layer"),
            linear_to_srgb: make_cp("linear_to_srgb", &out_mod, "linear_to_srgb"),
            lut_texture,
            lut_sampler,
            depth_mask_texture,
            has_external_depth_mask: false,
            lut_size: identity_lut.size,
            lut_enabled: false,
            lut_loaded: false,
            lut_intensity: 0.0,
            lut_cached_path: None,
            fast_preview: false,
            blend_only_interp: false,
            source_pair_hint: None,
            layer_placement: LayerPlacement::default(),
            timer: None,
            ctx,
            targets: Vec::new(),
            subframes: None,
            canvas: None,
            output_on_canvas: false,
            readbacks: VecDeque::new(),
            idle_readback_buffers: Vec::new(),
        }
    }

    pub fn set_fast_preview(&mut self, enabled: bool) {
        self.fast_preview = enabled;
    }

    pub fn set_blend_only_interp(&mut self, enabled: bool) {
        self.blend_only_interp = enabled;
    }

    pub fn set_source_pair_hint(&mut self, pair: Option<(u64, u64)>) {
        self.source_pair_hint = pair;
    }

    pub fn set_layer_placement(&mut self, placement: LayerPlacement) {
        self.layer_placement = placement;
    }

    pub fn enable_gpu_timing(&mut self) {
        self.timer = GpuTimer::new(&self.ctx);
    }

    pub fn begin_timed_frame(&mut self) {
        if let Some(timer) = &mut self.timer {
            timer.begin_frame();
        }
    }

    pub fn end_timed_frame(&mut self) {
        if let Some(timer) = &mut self.timer {
            timer.end_frame(&self.ctx);
        }
    }

    pub fn poll_gpu_time_us(&mut self) -> Option<f32> {
        self.timer.as_mut()?.poll_frame_us(&self.ctx)
    }

    pub fn set_depth_mask_rg8(&mut self, width: u32, height: u32, rg8: &[u8]) {
        let w = width.clamp(2, 8192);
        let h = height.clamp(2, 8192);
        let Some(required) = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(2))
        else {
            return;
        };
        if rg8.len() < required {
            return;
        }
        if self.depth_mask_texture.width() != w || self.depth_mask_texture.height() != h {
            self.depth_mask_texture = create_tex(
                &self.ctx.device,
                "vel-depth-mask",
                w,
                h,
                TextureFormat::Rg8Unorm,
                TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            );
        }
        self.ctx.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.depth_mask_texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &rg8[..required],
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 2),
                rows_per_image: Some(h),
            },
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.has_external_depth_mask = true;
    }

    pub fn clear_depth_mask(&mut self) {
        self.has_external_depth_mask = false;
    }

    pub fn is_lut_enabled(&self) -> bool {
        self.lut_enabled && self.lut_intensity > 0.0001
    }

    pub fn needs_impact_pass_for(impact: &EvaluatedImpactState) -> bool {
        needs_impact_pass(impact)
    }

    fn pair_flow_key(&self, is_nv12: bool, params: &FrameRenderParams) -> Option<CachedPairFlow> {
        let key = self.source_pair_hint?;
        let hud = params.motion_blur.clone().sanitized().hud_protection;
        let hud_zone_count = hud.preset_zones.len().min(8);
        let mut hud_zones_bits = [[0u32; 4]; 8];
        for (bits, rect) in hud_zones_bits.iter_mut().zip(&hud.preset_zones) {
            *bits = [rect.x, rect.y, rect.width, rect.height].map(f32::to_bits);
        }
        Some(CachedPairFlow {
            key,
            is_nv12,
            fast_preview: self.fast_preview,
            blend_only: self.is_blend_only(params),
            hud_enabled: hud.enabled,
            hud_threshold_bits: hud.static_threshold.to_bits(),
            hud_zone_count,
            hud_zones_bits,
        })
    }

    fn is_blend_only(&self, params: &FrameRenderParams) -> bool {
        self.blend_only_interp && !has_active_blur(params)
    }

    pub fn context(&self) -> &Arc<GpuContext> {
        &self.ctx
    }

    pub fn set_cube_lut(&mut self, lut: Option<&CubeLut3D>, intensity: f32) {
        if let Some(cube) = lut {
            self.lut_texture = create_lut_texture_3d(&self.ctx.device, &self.ctx.queue, cube);
            self.lut_size = cube.size;
            self.lut_loaded = true;
            self.lut_enabled = true;
            self.lut_intensity = if intensity.is_finite() {
                intensity.clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.lut_cached_path = None;
        } else {
            self.lut_enabled = false;
            self.lut_loaded = false;
            self.lut_intensity = 0.0;
            self.lut_cached_path = None;
        }
    }

    pub fn sync_lut_config(&mut self, config: &LutConfig) {
        let Some(path) = config.path.as_deref().filter(|p| !p.is_empty()) else {
            self.lut_enabled = false;
            self.lut_loaded = false;
            self.lut_intensity = 0.0;
            self.lut_cached_path = None;
            return;
        };
        if self.lut_cached_path.as_deref() != Some(path) {
            match CubeLut3D::from_file(Path::new(path)) {
                Ok(cube) => {
                    self.lut_texture =
                        create_lut_texture_3d(&self.ctx.device, &self.ctx.queue, &cube);
                    self.lut_size = cube.size;
                    self.lut_loaded = true;
                }
                Err(_) => {
                    self.lut_loaded = false;
                }
            }
            self.lut_cached_path = Some(path.to_string());
        }
        self.lut_enabled = config.enabled && self.lut_loaded;
        self.lut_intensity = if config.intensity.is_finite() {
            config.intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    pub fn texture_bytes(&self) -> u64 {
        let pixels = |width: u32, height: u32| u64::from(width) * u64::from(height);
        let layers = self.targets.iter().map(|layer| {
            pixels(layer.width, layer.height) * (LAYER_BYTES_PER_PIXEL + POST_BYTES_PER_PIXEL)
        });
        let canvas = self.canvas.iter().map(|canvas| {
            pixels(canvas.post.width, canvas.post.height)
                * (CANVAS_BYTES_PER_PIXEL + POST_BYTES_PER_PIXEL)
        });
        let subframes = self
            .subframes
            .iter()
            .map(|sub| pixels(sub.width, sub.height) * (MAX_GPU_SUBFRAMES as u64 * 3 / 2));
        layers.chain(canvas).chain(subframes).sum()
    }

    fn layer(&self) -> &ResolutionTargets {
        &self.targets[0]
    }

    fn output_post(&self) -> Option<&PostTargets> {
        if self.output_on_canvas {
            self.canvas.as_ref().map(|canvas| &canvas.post)
        } else {
            self.targets.first().map(|layer| &layer.post)
        }
    }

    pub fn current_output_view(&self) -> Option<(TextureView, u32, u32)> {
        self.output_post()
            .map(|post| (view(&post.output_srgb), post.width, post.height))
    }

    fn pair_is_loaded(&self, is_nv12: bool, params: &FrameRenderParams) -> bool {
        needs_second_frame(params)
            && self.layer().cached_pair_flow.is_some()
            && self.layer().cached_pair_flow == self.pair_flow_key(is_nv12, params)
    }

    fn prepare_frames(&mut self, is_nv12: bool, params: &FrameRenderParams) -> [bool; 2] {
        self.ensure_targets(params.width.max(16), params.height.max(16));
        let needs_second = needs_second_frame(params);
        let has_luma = needs_second && !self.is_blend_only(params);
        let first_id = self
            .source_pair_hint
            .map(|(a, b)| if shows_second_frame(params) { b } else { a });
        let second_id = self
            .source_pair_hint
            .map(|(_, b)| b)
            .filter(|_| needs_second);

        let layer = &mut self.targets[0];
        let holds = |frame: &FrameTargets, wanted: Option<u64>| {
            frame.loaded.is_some_and(|loaded| {
                Some(loaded.id) == wanted
                    && loaded.is_nv12 == is_nv12
                    && (loaded.has_luma || !has_luma)
            })
        };
        let [first, second] = &layer.frames;
        if (holds(second, first_id) && !holds(first, first_id))
            || (holds(first, second_id) && !holds(second, second_id))
        {
            layer.frames.swap(0, 1);
        }
        let stale = [
            !holds(&layer.frames[0], first_id),
            needs_second && !holds(&layer.frames[1], second_id),
        ];
        for ((frame, id), stale) in layer
            .frames
            .iter_mut()
            .zip([first_id, second_id])
            .zip(stale)
        {
            if stale {
                frame.loaded = id.map(|id| LoadedFrame {
                    id,
                    is_nv12,
                    has_luma,
                });
            }
        }
        layer.stale_frames = stale;
        stale
    }

    fn upload_rgba8_pair(&mut self, frame_a: &[u8], frame_b: &[u8], params: &FrameRenderParams) {
        let stale = self.prepare_frames(false, params);
        let t = self.layer();
        let first = if shows_second_frame(params) {
            frame_b
        } else {
            frame_a
        };
        for (target, data, stale) in [
            (&t.frames[0], first, stale[0]),
            (&t.frames[1], frame_b, stale[1]),
        ] {
            if stale {
                upload_texture_2d(
                    &self.ctx.queue,
                    &target.src_rgba,
                    t.width,
                    t.height,
                    4,
                    data,
                );
            }
        }
    }

    fn upload_nv12_pair(
        &mut self,
        y_a: &[u8],
        uv_a: &[u8],
        y_b: &[u8],
        uv_b: &[u8],
        params: &FrameRenderParams,
    ) {
        let stale = self.prepare_frames(true, params);
        let t = self.layer();
        let queue = &self.ctx.queue;
        let first = if shows_second_frame(params) {
            (y_b, uv_b)
        } else {
            (y_a, uv_a)
        };
        for (target, (y, uv), stale) in [
            (&t.frames[0], first, stale[0]),
            (&t.frames[1], (y_b, uv_b), stale[1]),
        ] {
            if stale {
                upload_texture_2d(queue, &target.src_nv12_y, t.width, t.height, 1, y);
                upload_texture_2d(
                    queue,
                    &target.src_nv12_uv,
                    t.width.div_ceil(2),
                    t.height.div_ceil(2),
                    2,
                    uv,
                );
            }
        }
    }

    pub fn render_rgba8_pair(
        &mut self,
        frame_a_rgba8: &[u8],
        frame_b_rgba8: &[u8],
        params: &FrameRenderParams,
        audit_linear_finiteness: bool,
    ) -> Result<RenderedFrameOutput, GpuError> {
        self.upload_rgba8_pair(frame_a_rgba8, frame_b_rgba8, params);
        self.execute_graph(false, params, audit_linear_finiteness)
    }

    pub fn render_rgba8_pair_to_view(
        &mut self,
        frame_a_rgba8: &[u8],
        frame_b_rgba8: &[u8],
        params: &FrameRenderParams,
    ) -> (TextureView, u32, u32) {
        self.upload_rgba8_pair(frame_a_rgba8, frame_b_rgba8, params);
        self.submit_graph_passes(false, params);
        let post = &self.layer().post;
        (view(&post.output_srgb), post.width, post.height)
    }

    pub fn render_nv12_pair(
        &mut self,
        y_a: &[u8],
        uv_a: &[u8],
        y_b: &[u8],
        uv_b: &[u8],
        params: &FrameRenderParams,
        audit_linear_finiteness: bool,
    ) -> Result<RenderedFrameOutput, GpuError> {
        self.upload_nv12_pair(y_a, uv_a, y_b, uv_b, params);
        self.execute_graph(true, params, audit_linear_finiteness)
    }

    pub fn render_nv12_pair_to_view(
        &mut self,
        y_a: &[u8],
        uv_a: &[u8],
        y_b: &[u8],
        uv_b: &[u8],
        params: &FrameRenderParams,
    ) -> (TextureView, u32, u32) {
        self.upload_nv12_pair(y_a, uv_a, y_b, uv_b, params);
        self.submit_graph_passes(true, params);
        let post = &self.layer().post;
        (view(&post.output_srgb), post.width, post.height)
    }

    pub fn render_nv12_subframes(
        &mut self,
        subframes: &[SubframeNv12<'_>],
        next_b: Option<(&[u8], &[u8])>,
        params: &FrameRenderParams,
        audit_linear_finiteness: bool,
    ) -> Result<RenderedFrameOutput, GpuError> {
        self.upload_nv12_subframes(subframes, next_b, params);
        let final_linear = self.submit_subframe_graph_passes(params);
        let t = self.layer();
        let (width, height) = (t.width, t.height);
        let non_finite_linear_pixels = if audit_linear_finiteness {
            self.count_non_finite_pixels(stage_texture(t, final_linear), width, height)?
        } else {
            0
        };
        Ok(RenderedFrameOutput {
            width,
            height,
            rgba8_srgb: self.readback_output_srgb()?,
            non_finite_linear_pixels,
        })
    }

    pub fn render_nv12_subframes_to_view(
        &mut self,
        subframes: &[SubframeNv12<'_>],
        next_b: Option<(&[u8], &[u8])>,
        params: &FrameRenderParams,
    ) -> (TextureView, u32, u32) {
        self.upload_nv12_subframes(subframes, next_b, params);
        self.submit_subframe_graph_passes(params);
        let post = &self.layer().post;
        (view(&post.output_srgb), post.width, post.height)
    }

    pub fn composite_nv12_subframes_layer(
        &mut self,
        subframes: &[SubframeNv12<'_>],
        next_b: Option<(&[u8], &[u8])>,
        params: &FrameRenderParams,
        opacity: f32,
        blend_mode: LayerBlendMode,
    ) {
        self.upload_nv12_subframes(subframes, next_b, params);
        self.submit_subframe_layer_composite_pass(params, opacity, blend_mode);
    }

    fn ensure_subframe_targets(&mut self, width: u32, height: u32) {
        if self
            .subframes
            .as_ref()
            .is_some_and(|s| s.width == width && s.height == height)
        {
            return;
        }
        let d = &self.ctx.device;
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
        let y_array = create_tex_array(
            d,
            "vel-subframe-y",
            width,
            height,
            MAX_GPU_SUBFRAMES as u32,
            TextureFormat::R8Unorm,
            usage,
        );
        let uv_array = create_tex_array(
            d,
            "vel-subframe-uv",
            width.div_ceil(2),
            height.div_ceil(2),
            MAX_GPU_SUBFRAMES as u32,
            TextureFormat::Rg8Unorm,
            usage,
        );
        let uniform_buf = create_uniform_buf::<SubframeAccumUniform>(d, "vel-subframe-u");
        self.subframes = Some(SubframeTargets {
            width,
            height,
            y_array,
            uv_array,
            uniform_buf,
        });
    }

    fn upload_nv12_subframes(
        &mut self,
        subframes: &[SubframeNv12<'_>],
        next_b: Option<(&[u8], &[u8])>,
        params: &FrameRenderParams,
    ) {
        let width = params.width.max(16);
        let height = params.height.max(16);
        self.ensure_targets(width, height);
        self.ensure_subframe_targets(width, height);
        let count = subframes.len().min(MAX_GPU_SUBFRAMES);
        let uv_w = width.div_ceil(2);
        let uv_h = height.div_ceil(2);
        let queue = &self.ctx.queue;
        let mut weights = [0.0f32; MAX_GPU_SUBFRAMES];
        if let Some(sub) = &self.subframes {
            for (idx, frame) in subframes.iter().take(count).enumerate() {
                upload_texture_2d_layer(
                    queue,
                    &sub.y_array,
                    idx as u32,
                    width,
                    height,
                    1,
                    frame.y_plane,
                );
                upload_texture_2d_layer(
                    queue,
                    &sub.uv_array,
                    idx as u32,
                    uv_w,
                    uv_h,
                    2,
                    frame.uv_plane,
                );
                weights[idx] = if frame.weight.is_finite() {
                    frame.weight.max(0.0)
                } else {
                    0.0
                };
            }
            let uniform = SubframeAccumUniform {
                width,
                height,
                count: count as u32,
                _pad0: 0,
                weights,
            };
            queue.write_buffer(&sub.uniform_buf, 0, bytemuck::bytes_of(&uniform));
        }

        let needs_second = needs_second_frame(params);
        let layer = &mut self.targets[0];
        layer.frames[0].loaded = None;
        layer.frames[1].loaded = None;
        layer.cached_pair_flow = None;
        layer.stale_frames = [false, needs_second];
        if needs_second
            && let Some((y_b, uv_b)) =
                next_b.or_else(|| subframes.last().map(|f| (f.y_plane, f.uv_plane)))
        {
            upload_texture_2d(queue, &layer.frames[1].src_nv12_y, width, height, 1, y_b);
            upload_texture_2d(queue, &layer.frames[1].src_nv12_uv, uv_w, uv_h, 2, uv_b);
        }
    }

    fn encode_subframe_accum(&self, pass: &mut ComputePass<'_>, needs_luma: bool) {
        let Some(sub) = &self.subframes else {
            return;
        };
        let t = self.layer();
        let device = &self.ctx.device;
        let v_y = view_2d_array(&sub.y_array);
        let v_uv = view_2d_array(&sub.uv_array);
        let v_linear = view(&t.frames[0].linear);
        let dx_full = t.width.div_ceil(8);
        let dy_full = t.height.div_ceil(8);
        if needs_luma {
            let v_luma = t.frames[0].luma.each_ref().map(view);
            dispatch_pass(
                device,
                pass,
                &self.subframe_accum_nv12_luma,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: sub.uniform_buf.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&v_y),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&v_uv),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&v_linear),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(&v_luma[0]),
                    },
                ],
                dx_full,
                dy_full,
            );
            let dx_l1 = (t.width / 2).max(1).div_ceil(8);
            let dy_l1 = (t.height / 2).max(1).div_ceil(8);
            let dx_l2 = (t.width / 4).max(1).div_ceil(8);
            let dy_l2 = (t.height / 4).max(1).div_ceil(8);
            for (level, (dx, dy)) in [(1, (dx_l1, dy_l1)), (2, (dx_l2, dy_l2))] {
                dispatch_pass(
                    device,
                    pass,
                    &self.downsample_2x,
                    &[
                        BindGroupEntry {
                            binding: 2,
                            resource: BindingResource::TextureView(&v_luma[level - 1]),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: BindingResource::TextureView(&v_luma[level]),
                        },
                    ],
                    dx,
                    dy,
                );
            }
        } else {
            dispatch_pass(
                device,
                pass,
                &self.subframe_accum_nv12,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: sub.uniform_buf.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&v_y),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&v_uv),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&v_linear),
                    },
                ],
                dx_full,
                dy_full,
            );
        }
    }

    fn submit_subframe_graph_passes(&mut self, params: &FrameRenderParams) -> FinalLinearStage {
        let needs_luma = needs_second_frame(params) && !self.is_blend_only(params);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-subframe-graph-encoder"),
            });
        let mut pass = compute_pass(&mut encoder, &mut self.timer);
        self.encode_subframe_accum(&mut pass, needs_luma);
        let final_stage = self.encode_linear_passes(&mut pass, true, params, false);
        let t = self.layer();
        self.encode_linear_to_srgb(&mut pass, &t.post, stage_texture(t, final_stage));
        drop(pass);
        self.ctx.queue.submit(Some(encoder.finish()));
        self.output_on_canvas = false;
        final_stage
    }

    fn submit_subframe_layer_composite_pass(
        &mut self,
        params: &FrameRenderParams,
        opacity: f32,
        blend_mode: LayerBlendMode,
    ) {
        let needs_luma = needs_second_frame(params) && !self.is_blend_only(params);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-subframe-layer-composite-encoder"),
            });
        let mut pass = compute_pass(&mut encoder, &mut self.timer);
        self.encode_subframe_accum(&mut pass, needs_luma);
        let layer_stage = self.encode_linear_passes(&mut pass, true, params, false);

        let layer = &self.targets[0];
        let Some(canvas) = self.canvas.as_mut() else {
            return;
        };
        let (width, height) = (canvas.post.width, canvas.post.height);
        let fit = compute_aspect_fit_rect(
            ClampedScissorRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            layer.width,
            layer.height,
        );
        let placement = self.layer_placement;
        let next_index = 1 - canvas.accum_index;
        let v_dst_in = view(&canvas.accum[canvas.accum_index]);
        let v_src_layer = view(stage_texture(layer, layer_stage));
        let v_dst_out = view(&canvas.accum[next_index]);
        let comp_data = build_composite_uniform(
            fit,
            width,
            height,
            placement,
            opacity,
            blend_mode,
            !canvas.has_content,
        );
        self.ctx
            .queue
            .write_buffer(&canvas.comp_uniform_buf, 0, bytemuck::bytes_of(&comp_data));

        dispatch_pass(
            &self.ctx.device,
            &mut pass,
            &self.composite_layer,
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&v_dst_in),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&v_src_layer),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&v_dst_out),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: canvas.comp_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(&self.lut_sampler),
                },
            ],
            width.div_ceil(8),
            height.div_ceil(8),
        );
        drop(pass);
        self.ctx.queue.submit(Some(encoder.finish()));
        canvas.accum_index = next_index;
        canvas.has_content = true;
    }

    pub fn begin_layer_stack(&mut self, width: u32, height: u32) {
        let width = width.max(16);
        let height = height.max(16);
        if let Some(canvas) = &mut self.canvas
            && canvas.post.width == width
            && canvas.post.height == height
        {
            canvas.accum_index = 0;
            canvas.has_content = false;
            return;
        }
        let device = &self.ctx.device;
        let usage = TextureUsages::TEXTURE_BINDING
            | TextureUsages::STORAGE_BINDING
            | TextureUsages::COPY_SRC
            | TextureUsages::COPY_DST;
        self.canvas = Some(CanvasTargets {
            accum: ["canvas_accum_a", "canvas_accum_b"].map(|label| {
                create_tex(device, label, width, height, LINEAR_WORKING_FORMAT, usage)
            }),
            accum_index: 0,
            has_content: false,
            comp_uniform_buf: create_uniform_buf::<CompositeUniform>(device, "vel-comp-u"),
            post: PostTargets::new(device, width, height),
        });
    }

    pub fn composite_nv12_layer(
        &mut self,
        frame_a: (&[u8], &[u8]),
        frame_b: (&[u8], &[u8]),
        params: &FrameRenderParams,
        opacity: f32,
        blend_mode: LayerBlendMode,
    ) {
        self.upload_nv12_pair(frame_a.0, frame_a.1, frame_b.0, frame_b.1, params);
        self.submit_layer_composite_pass(true, params, opacity, blend_mode);
    }

    pub fn composite_rgba8_layer(
        &mut self,
        frame_a_rgba8: &[u8],
        frame_b_rgba8: &[u8],
        params: &FrameRenderParams,
        opacity: f32,
        blend_mode: LayerBlendMode,
    ) {
        self.upload_rgba8_pair(frame_a_rgba8, frame_b_rgba8, params);
        self.submit_layer_composite_pass(false, params, opacity, blend_mode);
    }

    pub fn apply_adjustment_impact_to_stack(&mut self, impact: &EvaluatedImpactState) {
        let Some(canvas) = self.canvas.as_ref().filter(|canvas| canvas.has_content) else {
            return;
        };
        if !needs_impact_pass(impact) {
            return;
        }
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-adjustment-impact-encoder"),
            });
        let mut pass = compute_pass(&mut encoder, &mut self.timer);
        let result = self.encode_impact(
            &mut pass,
            &canvas.post,
            &canvas.accum[canvas.accum_index],
            impact,
        );
        drop(pass);
        encoder.copy_texture_to_texture(
            whole_texture(result),
            whole_texture(&canvas.accum[canvas.accum_index]),
            Extent3d {
                width: canvas.post.width,
                height: canvas.post.height,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit(Some(encoder.finish()));
    }

    fn submit_canvas_output(&mut self) {
        let Some(canvas) = self.canvas.as_ref() else {
            return;
        };
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-stack-output-encoder"),
            });
        let mut pass = compute_pass(&mut encoder, &mut self.timer);
        self.encode_linear_to_srgb(&mut pass, &canvas.post, &canvas.accum[canvas.accum_index]);
        drop(pass);
        self.ctx.queue.submit(Some(encoder.finish()));
        self.output_on_canvas = true;
    }

    pub fn finish_layer_stack_to_view(&mut self) -> Option<(TextureView, u32, u32)> {
        self.submit_canvas_output();
        self.canvas.as_ref().map(|canvas| {
            (
                view(&canvas.post.output_srgb),
                canvas.post.width,
                canvas.post.height,
            )
        })
    }

    pub fn finish_layer_stack_to_rgba8(
        &mut self,
        audit_linear_finiteness: bool,
    ) -> Result<RenderedFrameOutput, GpuError> {
        self.submit_canvas_output();
        let Some(canvas) = self.canvas.as_ref() else {
            return Err(GpuError::DeviceRequest("layer stack not begun".to_string()));
        };
        let (width, height) = (canvas.post.width, canvas.post.height);
        let non_finite_linear_pixels = if audit_linear_finiteness {
            self.count_non_finite_pixels(&canvas.accum[canvas.accum_index], width, height)?
        } else {
            0
        };
        Ok(RenderedFrameOutput {
            width,
            height,
            rgba8_srgb: self.readback_output_srgb()?,
            non_finite_linear_pixels,
        })
    }

    fn count_non_finite_pixels(
        &self,
        texture: &Texture,
        width: u32,
        height: u32,
    ) -> Result<usize, GpuError> {
        let linear_raw =
            readback_texture_2d(&self.ctx.device, &self.ctx.queue, texture, width, height, 8)?;
        Ok(count_non_finite_rgba16f(&linear_raw))
    }

    pub fn queue_readback(&mut self) {
        let Some(post) = self.output_post() else {
            return;
        };
        let (width, height) = (post.width, post.height);
        let row_bytes = width.saturating_mul(4);
        let padded_row = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = u64::from(padded_row).saturating_mul(u64::from(height));
        self.idle_readback_buffers
            .retain(|buffer| buffer.size() == size);
        let buffer = self.idle_readback_buffers.pop().unwrap_or_else(|| {
            self.ctx.device.create_buffer(&BufferDescriptor {
                label: Some("vel-readback-rgba8"),
                size,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        });
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-readback-encoder"),
            });
        if let Some(post) = self.output_post() {
            encoder.copy_texture_to_buffer(
                whole_texture(&post.output_srgb),
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_row),
                        rows_per_image: Some(height),
                    },
                },
                Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }
        let submission = self.ctx.queue.submit(Some(encoder.finish()));
        let (tx, mapped) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.readbacks.push_back(PendingReadback {
            buffer,
            mapped,
            submission,
            row_bytes,
            padded_row,
            height,
        });
    }

    pub fn pending_readbacks(&self) -> usize {
        self.readbacks.len()
    }

    pub fn take_readback(&mut self) -> Result<Option<Vec<u8>>, GpuError> {
        let oldest = self.readbacks.pop_front();
        oldest
            .map(|pending| self.resolve_readback(pending))
            .transpose()
    }

    fn readback_output_srgb(&mut self) -> Result<Vec<u8>, GpuError> {
        self.queue_readback();
        let Some(newest) = self.readbacks.pop_back() else {
            return Err(GpuError::DeviceRequest("readback queue empty".to_string()));
        };
        self.resolve_readback(newest)
    }

    fn resolve_readback(&mut self, pending: PendingReadback) -> Result<Vec<u8>, GpuError> {
        self.ctx
            .device
            .poll(PollType::Wait {
                submission_index: pending.submission,
                timeout: None,
            })
            .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
        pending
            .mapped
            .recv()
            .map_err(|err| GpuError::DeviceRequest(err.to_string()))?
            .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
        let mapped = pending
            .buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
        let cap =
            usize::try_from(u64::from(pending.row_bytes).saturating_mul(u64::from(pending.height)))
                .unwrap_or(0);
        let mut out = Vec::with_capacity(cap);
        for row in mapped.chunks_exact(pending.padded_row as usize) {
            out.extend_from_slice(&row[..pending.row_bytes as usize]);
        }
        drop(mapped);
        pending.buffer.unmap();
        if self.idle_readback_buffers.len() < 4 {
            self.idle_readback_buffers.push(pending.buffer);
        }
        Ok(out)
    }

    fn submit_layer_composite_pass(
        &mut self,
        is_nv12: bool,
        params: &FrameRenderParams,
        opacity: f32,
        blend_mode: LayerBlendMode,
    ) {
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-layer-composite-encoder"),
            });
        let mut pass = compute_pass(&mut encoder, &mut self.timer);
        let layer_stage = self.encode_linear_passes(&mut pass, is_nv12, params, true);

        let layer = &self.targets[0];
        let Some(canvas) = self.canvas.as_mut() else {
            return;
        };
        let (width, height) = (canvas.post.width, canvas.post.height);
        let fit = compute_aspect_fit_rect(
            ClampedScissorRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            layer.width,
            layer.height,
        );
        let placement = self.layer_placement;
        let next_index = 1 - canvas.accum_index;
        let v_dst_in = view(&canvas.accum[canvas.accum_index]);
        let v_src_layer = view(stage_texture(layer, layer_stage));
        let v_dst_out = view(&canvas.accum[next_index]);
        let comp_data = build_composite_uniform(
            fit,
            width,
            height,
            placement,
            opacity,
            blend_mode,
            !canvas.has_content,
        );
        self.ctx
            .queue
            .write_buffer(&canvas.comp_uniform_buf, 0, bytemuck::bytes_of(&comp_data));

        dispatch_pass(
            &self.ctx.device,
            &mut pass,
            &self.composite_layer,
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&v_dst_in),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&v_src_layer),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&v_dst_out),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: canvas.comp_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(&self.lut_sampler),
                },
            ],
            width.div_ceil(8),
            height.div_ceil(8),
        );
        drop(pass);

        self.ctx.queue.submit(Some(encoder.finish()));
        canvas.accum_index = next_index;
        canvas.has_content = true;
    }

    fn execute_graph(
        &mut self,
        is_nv12: bool,
        params: &FrameRenderParams,
        audit_linear_finiteness: bool,
    ) -> Result<RenderedFrameOutput, GpuError> {
        let final_linear = self.submit_graph_passes(is_nv12, params);
        let t = self.layer();
        let (width, height) = (t.width, t.height);
        let non_finite_linear_pixels = if audit_linear_finiteness {
            self.count_non_finite_pixels(stage_texture(t, final_linear), width, height)?
        } else {
            0
        };
        Ok(RenderedFrameOutput {
            width,
            height,
            rgba8_srgb: self.readback_output_srgb()?,
            non_finite_linear_pixels,
        })
    }

    fn submit_graph_passes(
        &mut self,
        is_nv12: bool,
        params: &FrameRenderParams,
    ) -> FinalLinearStage {
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("vel-linear-graph-encoder"),
            });
        let mut pass = compute_pass(&mut encoder, &mut self.timer);
        let final_stage = self.encode_linear_passes(&mut pass, is_nv12, params, true);
        let t = self.layer();
        self.encode_linear_to_srgb(&mut pass, &t.post, stage_texture(t, final_stage));
        drop(pass);
        self.ctx.queue.submit(Some(encoder.finish()));
        self.output_on_canvas = false;
        final_stage
    }

    fn encode_linear_passes(
        &mut self,
        pass: &mut ComputePass<'_>,
        is_nv12: bool,
        params: &FrameRenderParams,
        allow_pair_cache: bool,
    ) -> FinalLinearStage {
        let blur = params.motion_blur.clone().sanitized();
        let need_flow_or_blur = needs_second_frame(params);
        let has_blur = has_active_blur(params);
        let blend_only = self.is_blend_only(params);
        let needs_luma = need_flow_or_blur && !blend_only;
        let pair_hit = allow_pair_cache && needs_luma && self.pair_is_loaded(is_nv12, params);

        let post_blur_stage = {
            let t = self.layer();
            let device = &self.ctx.device;
            let queue = &self.ctx.queue;
            let width = t.width;
            let height = t.height;

            let v_lin_a = view(&t.frames[0].linear);
            let v_lin_b = view(&t.frames[1].linear);
            let v_luma_a = t.frames[0].luma.each_ref().map(view);
            let v_luma_b = t.frames[1].luma.each_ref().map(view);
            let v_flow_l2 = view(&t.flow_l2);
            let v_flow_l1 = view(&t.flow_l1);
            let v_raw_flow = view(&t.raw_flow);
            let v_masked_flow = view(&t.masked_flow);
            let v_interp = view(&t.interpolated);
            let v_tile_max = view(&t.tile_max);
            let v_neighbor_max = view(&t.neighbor_max);
            let v_blurred = view(&t.blurred);

            let dispatch_dims = |w: u32, h: u32| (w.div_ceil(8), h.div_ceil(8));
            let (dx_full, dy_full) = dispatch_dims(width, height);
            let (dx_l1, dy_l1) = dispatch_dims((width / 2).max(1), (height / 2).max(1));
            let (dx_l2, dy_l2) = dispatch_dims((width / 4).max(1), (height / 4).max(1));
            let (dx_tile, dy_tile) = dispatch_dims(t.tile_width, t.tile_height);

            let frames = [
                (&t.frames[0], &v_lin_a, &v_luma_a),
                (&t.frames[1], &v_lin_b, &v_luma_b),
            ];
            for ((frame, v_linear, v_luma), stale) in frames.into_iter().zip(t.stale_frames) {
                if !stale {
                    continue;
                }
                let pipeline = match (is_nv12, needs_luma) {
                    (true, true) => &self.nv12_to_linear_luma,
                    (true, false) => &self.nv12_to_linear,
                    (false, true) => &self.rgba8_to_linear_luma,
                    (false, false) => &self.rgba8_to_linear,
                };
                let (v_rgba, v_y, v_uv) = (
                    view(&frame.src_rgba),
                    view(&frame.src_nv12_y),
                    view(&frame.src_nv12_uv),
                );
                if is_nv12 {
                    let entries = [
                        BindGroupEntry {
                            binding: 2,
                            resource: BindingResource::TextureView(&v_y),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: BindingResource::TextureView(&v_uv),
                        },
                        BindGroupEntry {
                            binding: 4,
                            resource: BindingResource::TextureView(v_linear),
                        },
                        BindGroupEntry {
                            binding: 5,
                            resource: BindingResource::TextureView(&v_luma[0]),
                        },
                    ];
                    let count = if needs_luma { 4 } else { 3 };
                    dispatch_pass(device, pass, pipeline, &entries[..count], dx_full, dy_full);
                } else {
                    let entries = [
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::TextureView(&v_rgba),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::TextureView(v_linear),
                        },
                        BindGroupEntry {
                            binding: 5,
                            resource: BindingResource::TextureView(&v_luma[0]),
                        },
                    ];
                    let count = if needs_luma { 3 } else { 2 };
                    dispatch_pass(device, pass, pipeline, &entries[..count], dx_full, dy_full);
                }
                if needs_luma {
                    for (level, (dx, dy)) in [(1, (dx_l1, dy_l1)), (2, (dx_l2, dy_l2))] {
                        dispatch_pass(
                            device,
                            pass,
                            &self.downsample_2x,
                            &[
                                BindGroupEntry {
                                    binding: 2,
                                    resource: BindingResource::TextureView(&v_luma[level - 1]),
                                },
                                BindGroupEntry {
                                    binding: 3,
                                    resource: BindingResource::TextureView(&v_luma[level]),
                                },
                            ],
                            dx,
                            dy,
                        );
                    }
                }
            }

            if need_flow_or_blur {
                let safe_phase = if params.phase.is_finite() {
                    params.phase.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let flow_data = FlowParamsUniform {
                    width,
                    height,
                    phase: safe_phase,
                    is_scene_cut: if blend_only {
                        2
                    } else {
                        u32::from(params.is_scene_cut)
                    },
                };
                queue.write_buffer(&t.flow_uniform_buf, 0, bytemuck::bytes_of(&flow_data));

                if needs_luma && !pair_hit {
                    let mut zones = [[0.0f32; 4]; 8];
                    let zone_count = blur.hud_protection.preset_zones.len().min(8);
                    for (idx, rect) in blur
                        .hud_protection
                        .preset_zones
                        .iter()
                        .take(zone_count)
                        .enumerate()
                    {
                        zones[idx] = [rect.x, rect.y, rect.width, rect.height];
                    }
                    let hud_data = HudMaskUniform {
                        width,
                        height,
                        enabled: u32::from(blur.hud_protection.enabled),
                        zone_count: zone_count as u32,
                        static_threshold: blur.hud_protection.static_threshold,
                        feather_px: 2.0,
                        _pad0: 0.0,
                        _pad1: 0.0,
                        zones,
                    };
                    queue.write_buffer(&t.hud_uniform_buf, 0, bytemuck::bytes_of(&hud_data));

                    dispatch_pass(
                        device,
                        pass,
                        &self.estimate_flow_l2,
                        &[
                            BindGroupEntry {
                                binding: 4,
                                resource: BindingResource::TextureView(&v_luma_a[2]),
                            },
                            BindGroupEntry {
                                binding: 5,
                                resource: BindingResource::TextureView(&v_luma_b[2]),
                            },
                            BindGroupEntry {
                                binding: 10,
                                resource: BindingResource::TextureView(&v_flow_l2),
                            },
                            BindGroupEntry {
                                binding: 11,
                                resource: t.flow_uniform_buf.as_entire_binding(),
                            },
                        ],
                        dx_l2,
                        dy_l2,
                    );
                    dispatch_pass(
                        device,
                        pass,
                        &self.estimate_flow_l1,
                        &[
                            BindGroupEntry {
                                binding: 4,
                                resource: BindingResource::TextureView(&v_luma_a[1]),
                            },
                            BindGroupEntry {
                                binding: 5,
                                resource: BindingResource::TextureView(&v_luma_b[1]),
                            },
                            BindGroupEntry {
                                binding: 6,
                                resource: BindingResource::TextureView(&v_flow_l2),
                            },
                            BindGroupEntry {
                                binding: 10,
                                resource: BindingResource::TextureView(&v_flow_l1),
                            },
                            BindGroupEntry {
                                binding: 11,
                                resource: t.flow_uniform_buf.as_entire_binding(),
                            },
                        ],
                        dx_l1,
                        dy_l1,
                    );
                    if self.fast_preview {
                        dispatch_pass(
                            device,
                            pass,
                            &self.upsample_flow_2x,
                            &[
                                BindGroupEntry {
                                    binding: 6,
                                    resource: BindingResource::TextureView(&v_flow_l1),
                                },
                                BindGroupEntry {
                                    binding: 10,
                                    resource: BindingResource::TextureView(&v_raw_flow),
                                },
                                BindGroupEntry {
                                    binding: 11,
                                    resource: t.flow_uniform_buf.as_entire_binding(),
                                },
                            ],
                            dx_full,
                            dy_full,
                        );
                    } else {
                        dispatch_pass(
                            device,
                            pass,
                            &self.estimate_flow_l0,
                            &[
                                BindGroupEntry {
                                    binding: 4,
                                    resource: BindingResource::TextureView(&v_luma_a[0]),
                                },
                                BindGroupEntry {
                                    binding: 5,
                                    resource: BindingResource::TextureView(&v_luma_b[0]),
                                },
                                BindGroupEntry {
                                    binding: 6,
                                    resource: BindingResource::TextureView(&v_flow_l1),
                                },
                                BindGroupEntry {
                                    binding: 10,
                                    resource: BindingResource::TextureView(&v_raw_flow),
                                },
                                BindGroupEntry {
                                    binding: 11,
                                    resource: t.flow_uniform_buf.as_entire_binding(),
                                },
                            ],
                            dx_full,
                            dy_full,
                        );
                    }

                    dispatch_pass(
                        device,
                        pass,
                        &self.apply_hud_mask,
                        &[
                            BindGroupEntry {
                                binding: 0,
                                resource: BindingResource::TextureView(&v_luma_a[0]),
                            },
                            BindGroupEntry {
                                binding: 1,
                                resource: BindingResource::TextureView(&v_luma_b[0]),
                            },
                            BindGroupEntry {
                                binding: 2,
                                resource: BindingResource::TextureView(&v_raw_flow),
                            },
                            BindGroupEntry {
                                binding: 3,
                                resource: BindingResource::TextureView(&v_masked_flow),
                            },
                            BindGroupEntry {
                                binding: 4,
                                resource: t.hud_uniform_buf.as_entire_binding(),
                            },
                            BindGroupEntry {
                                binding: 5,
                                resource: BindingResource::TextureView(&v_tile_max),
                            },
                        ],
                        t.tile_width,
                        t.tile_height,
                    );
                }

                let (interp_view, interp_stage) =
                    if params.is_scene_cut || !allow_pair_cache || safe_phase <= 0.001 {
                        (&v_lin_a, FinalLinearStage::LinearA)
                    } else if safe_phase >= 0.999 {
                        (&v_lin_b, FinalLinearStage::LinearB)
                    } else {
                        dispatch_pass(
                            device,
                            pass,
                            &self.warp_interpolate,
                            &[
                                BindGroupEntry {
                                    binding: 11,
                                    resource: t.flow_uniform_buf.as_entire_binding(),
                                },
                                BindGroupEntry {
                                    binding: 12,
                                    resource: BindingResource::TextureView(&v_lin_a),
                                },
                                BindGroupEntry {
                                    binding: 13,
                                    resource: BindingResource::TextureView(&v_lin_b),
                                },
                                BindGroupEntry {
                                    binding: 14,
                                    resource: BindingResource::TextureView(&v_masked_flow),
                                },
                                BindGroupEntry {
                                    binding: 15,
                                    resource: BindingResource::TextureView(&v_interp),
                                },
                                BindGroupEntry {
                                    binding: 16,
                                    resource: BindingResource::Sampler(&self.lut_sampler),
                                },
                            ],
                            dx_full,
                            dy_full,
                        );
                        (&v_interp, FinalLinearStage::Interpolated)
                    };

                if has_blur {
                    let shutter_scale = (blur.shutter_angle / 360.0) * blur.blur_amount * 0.5;
                    let rsmb_data = RsmbUniform {
                        width,
                        height,
                        tile_width: t.tile_width,
                        tile_height: t.tile_height,
                        enabled: 1,
                        samples: blur.samples,
                        is_scene_cut: 0,
                        fit_samples_to_motion: u32::from(self.fast_preview),
                        shutter_scale,
                        sensitivity: blur.sensitivity,
                        _pad1: 0.0,
                        _pad2: 0.0,
                    };
                    queue.write_buffer(&t.rsmb_uniform_buf, 0, bytemuck::bytes_of(&rsmb_data));

                    dispatch_pass(
                        device,
                        pass,
                        &self.rsmb_neighbor_max,
                        &[
                            BindGroupEntry {
                                binding: 0,
                                resource: t.rsmb_uniform_buf.as_entire_binding(),
                            },
                            BindGroupEntry {
                                binding: 3,
                                resource: BindingResource::TextureView(&v_tile_max),
                            },
                            BindGroupEntry {
                                binding: 4,
                                resource: BindingResource::TextureView(&v_neighbor_max),
                            },
                        ],
                        dx_tile,
                        dy_tile,
                    );
                    dispatch_pass(
                        device,
                        pass,
                        &self.rsmb_gather_blur,
                        &[
                            BindGroupEntry {
                                binding: 0,
                                resource: t.rsmb_uniform_buf.as_entire_binding(),
                            },
                            BindGroupEntry {
                                binding: 5,
                                resource: BindingResource::TextureView(interp_view),
                            },
                            BindGroupEntry {
                                binding: 6,
                                resource: BindingResource::TextureView(&v_masked_flow),
                            },
                            BindGroupEntry {
                                binding: 7,
                                resource: BindingResource::TextureView(&v_neighbor_max),
                            },
                            BindGroupEntry {
                                binding: 8,
                                resource: BindingResource::TextureView(&v_blurred),
                            },
                            BindGroupEntry {
                                binding: 9,
                                resource: BindingResource::Sampler(&self.lut_sampler),
                            },
                        ],
                        dx_full,
                        dy_full,
                    );
                    FinalLinearStage::Blurred
                } else {
                    interp_stage
                }
            } else {
                FinalLinearStage::LinearA
            }
        };

        self.targets[0].cached_pair_flow = (allow_pair_cache && needs_luma)
            .then(|| self.pair_flow_key(is_nv12, params))
            .flatten();

        let safe_impact = params.impact.sanitized();
        let t = self.layer();
        let pre_impact_stage = if safe_impact.depth_fx_enabled || safe_impact.fg_glow_enabled {
            let depth_src = stage_texture(t, post_blur_stage);
            let depth_data = DepthSegUniform {
                width: t.width,
                height: t.height,
                depth_enabled: u32::from(safe_impact.depth_fx_enabled),
                fg_enabled: u32::from(safe_impact.fg_glow_enabled),
                protect_hud: u32::from(safe_impact.depth_protect_hud && needs_luma),
                has_external_map: u32::from(self.has_external_depth_mask),
                scan_progress: safe_impact.depth_scan_progress,
                scan_width: safe_impact.depth_scan_width,
                scan_intensity: safe_impact.depth_scan_intensity,
                bokeh_radius_px: safe_impact.depth_bokeh_radius_px,
                focal_depth: safe_impact.depth_focal_depth,
                fog_density: safe_impact.depth_fog_density,
                scan_color_r: safe_impact.depth_scan_color[0],
                scan_color_g: safe_impact.depth_scan_color[1],
                scan_color_b: safe_impact.depth_scan_color[2],
                rim_width_px: safe_impact.fg_rim_width_px,
                fog_color_r: safe_impact.depth_fog_color[0],
                fog_color_g: safe_impact.depth_fog_color[1],
                fog_color_b: safe_impact.depth_fog_color[2],
                rim_intensity: safe_impact.fg_rim_intensity,
                rim_color_r: safe_impact.fg_rim_color[0],
                rim_color_g: safe_impact.fg_rim_color[1],
                rim_color_b: safe_impact.fg_rim_color[2],
                bg_desaturate: safe_impact.fg_bg_desaturate,
            };
            self.ctx
                .queue
                .write_buffer(&t.depth_uniform_buf, 0, bytemuck::bytes_of(&depth_data));
            dispatch_pass(
                &self.ctx.device,
                pass,
                &self.depth_segment_composite,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: t.depth_uniform_buf.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&view(depth_src)),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&view(&self.depth_mask_texture)),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&view(&t.masked_flow)),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(&view(&t.depth_composited)),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::Sampler(&self.lut_sampler),
                    },
                ],
                t.width.div_ceil(8),
                t.height.div_ceil(8),
            );
            FinalLinearStage::DepthComposited
        } else {
            post_blur_stage
        };

        let source = stage_texture(t, pre_impact_stage);
        let result = self.encode_impact(pass, &t.post, source, &safe_impact);
        if std::ptr::eq(result, source) {
            pre_impact_stage
        } else if std::ptr::eq(result, &t.post.impacted) {
            FinalLinearStage::Impacted
        } else {
            FinalLinearStage::Composited
        }
    }

    fn encode_impact<'t>(
        &self,
        pass: &mut ComputePass<'_>,
        post: &'t PostTargets,
        source: &'t Texture,
        impact: &EvaluatedImpactState,
    ) -> &'t Texture {
        let impact = impact.sanitized();
        if !needs_impact_pass(&impact) {
            return source;
        }
        let device = &self.ctx.device;
        let (width, height) = (post.width, post.height);
        let (dx_full, dy_full) = (width.div_ceil(8), height.div_ceil(8));

        let impact_data = ImpactUniform {
            width,
            height,
            mirror_edges: u32::from(impact.mirror_edges),
            glow_enabled: u32::from(impact.glow_enabled),
            zoom_scale: impact.zoom_scale,
            anchor_x: impact.anchor_x,
            anchor_y: impact.anchor_y,
            shake_x_px: impact.shake_x_px,
            shake_y_px: impact.shake_y_px,
            shake_rot_rad: impact.shake_rot_rad,
            rgb_amount_px: impact.rgb_amount_px,
            rgb_falloff: impact.rgb_falloff,
            glow_threshold: impact.glow_threshold,
            glow_intensity: impact.glow_intensity,
            glow_radius: impact.glow_radius,
            rgb_angle_rad: impact.rgb_angle_rad,
            flash_exposure_gain: impact.flash_exposure_gain,
            flash_contrast: impact.flash_contrast,
            flash_desaturate: impact.flash_desaturate,
            radial_blur_amount: impact.radial_blur_amount,
        };
        self.ctx.queue.write_buffer(
            &post.impact_uniform_buf,
            0,
            bytemuck::bytes_of(&impact_data),
        );

        let transformed = if needs_spatial_transform(&impact) {
            dispatch_pass(
                device,
                pass,
                &self.impact_transform,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: post.impact_uniform_buf.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&view(source)),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&view(&post.impacted)),
                    },
                ],
                dx_full,
                dy_full,
            );
            &post.impacted
        } else {
            source
        };
        if !impact.glow_enabled || impact.glow_intensity <= 0.001 {
            return transformed;
        }

        let mut bloom = transformed;
        for level in &post.glow[..(impact.glow_iterations as usize).clamp(1, GLOW_LEVELS)] {
            dispatch_pass(
                device,
                pass,
                &self.kawase_down,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: post.impact_uniform_buf.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&view(bloom)),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(&view(level)),
                    },
                ],
                level.width().div_ceil(8),
                level.height().div_ceil(8),
            );
            bloom = level;
        }
        dispatch_pass(
            device,
            pass,
            &self.kawase_composite,
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: post.impact_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::TextureView(&view(transformed)),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(&view(bloom)),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&view(&post.composited)),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::Sampler(&self.lut_sampler),
                },
            ],
            dx_full,
            dy_full,
        );
        &post.composited
    }

    fn encode_linear_to_srgb(
        &self,
        pass: &mut ComputePass<'_>,
        post: &PostTargets,
        source: &Texture,
    ) {
        let lut_data = LutUniform {
            enabled: u32::from(self.lut_enabled && self.lut_intensity > 0.0001),
            intensity: self.lut_intensity,
            size: self.lut_size as f32,
            _pad0: 0.0,
        };
        self.ctx
            .queue
            .write_buffer(&post.lut_uniform_buf, 0, bytemuck::bytes_of(&lut_data));
        dispatch_pass(
            &self.ctx.device,
            pass,
            &self.linear_to_srgb,
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&view(source)),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&view(&post.output_srgb)),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&view(&self.lut_texture)),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(&self.lut_sampler),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: post.lut_uniform_buf.as_entire_binding(),
                },
            ],
            post.width.div_ceil(8),
            post.height.div_ceil(8),
        );
    }

    fn ensure_targets(&mut self, width: u32, height: u32) {
        let existing = self
            .targets
            .iter()
            .position(|t| t.width == width && t.height == height);
        if let Some(position) = existing {
            self.targets[..=position].rotate_right(1);
            return;
        }
        self.targets.truncate(MAX_LAYER_RESOLUTIONS - 1);
        let d = &self.ctx.device;
        let w1 = (width / 2).max(1);
        let h1 = (height / 2).max(1);
        let w2 = (width / 4).max(1);
        let h2 = (height / 4).max(1);
        let tile_width = width.div_ceil(16);
        let tile_height = height.div_ceil(16);

        let upload_usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
        let rw_linear = TextureUsages::TEXTURE_BINDING
            | TextureUsages::STORAGE_BINDING
            | TextureUsages::COPY_SRC;

        let created = ResolutionTargets {
            width,
            height,
            tile_width,
            tile_height,
            frames: std::array::from_fn(|_| FrameTargets {
                loaded: None,
                src_rgba: create_tex(
                    d,
                    "src_rgba",
                    width,
                    height,
                    TextureFormat::Rgba8Unorm,
                    upload_usage,
                ),
                src_nv12_y: create_tex(
                    d,
                    "src_y",
                    width,
                    height,
                    TextureFormat::R8Unorm,
                    upload_usage,
                ),
                src_nv12_uv: create_tex(
                    d,
                    "src_uv",
                    width.div_ceil(2),
                    height.div_ceil(2),
                    TextureFormat::Rg8Unorm,
                    upload_usage,
                ),
                linear: create_tex(d, "linear", width, height, LINEAR_WORKING_FORMAT, rw_linear),
                luma: [(width, height), (w1, h1), (w2, h2)]
                    .map(|(w, h)| create_tex(d, "luma", w, h, TextureFormat::R32Float, rw_linear)),
            }),
            stale_frames: [true, true],
            flow_l2: create_tex(d, "flow_l2", w2, h2, LINEAR_WORKING_FORMAT, rw_linear),
            flow_l1: create_tex(d, "flow_l1", w1, h1, LINEAR_WORKING_FORMAT, rw_linear),
            raw_flow: create_tex(
                d,
                "raw_flow",
                width,
                height,
                LINEAR_WORKING_FORMAT,
                rw_linear,
            ),
            masked_flow: create_tex(
                d,
                "masked_flow",
                width,
                height,
                LINEAR_WORKING_FORMAT,
                rw_linear,
            ),
            interpolated: create_tex(
                d,
                "interpolated",
                width,
                height,
                LINEAR_WORKING_FORMAT,
                rw_linear,
            ),
            tile_max: create_tex(
                d,
                "tile_max",
                tile_width,
                tile_height,
                LINEAR_WORKING_FORMAT,
                rw_linear,
            ),
            neighbor_max: create_tex(
                d,
                "neighbor_max",
                tile_width,
                tile_height,
                LINEAR_WORKING_FORMAT,
                rw_linear,
            ),
            blurred: create_tex(
                d,
                "blurred",
                width,
                height,
                LINEAR_WORKING_FORMAT,
                rw_linear,
            ),
            depth_composited: create_tex(
                d,
                "depth_composited",
                width,
                height,
                LINEAR_WORKING_FORMAT,
                rw_linear,
            ),
            flow_uniform_buf: create_uniform_buf::<FlowParamsUniform>(d, "vel-flow-u"),
            hud_uniform_buf: create_uniform_buf::<HudMaskUniform>(d, "vel-hud-u"),
            rsmb_uniform_buf: create_uniform_buf::<RsmbUniform>(d, "vel-rsmb-u"),
            depth_uniform_buf: create_uniform_buf::<DepthSegUniform>(d, "vel-depth-u"),
            cached_pair_flow: None,
            post: PostTargets::new(d, width, height),
        };
        self.targets.insert(0, created);
    }
}

impl PostTargets {
    fn new(d: &wgpu::Device, width: u32, height: u32) -> Self {
        let usage = TextureUsages::TEXTURE_BINDING
            | TextureUsages::STORAGE_BINDING
            | TextureUsages::COPY_SRC;
        Self {
            width,
            height,
            impacted: create_tex(d, "impacted", width, height, LINEAR_WORKING_FORMAT, usage),
            glow: std::array::from_fn(|level| {
                let (w, h) = (width >> (level + 1), height >> (level + 1));
                create_tex(d, "glow", w, h, LINEAR_WORKING_FORMAT, usage)
            }),
            composited: create_tex(d, "composited", width, height, LINEAR_WORKING_FORMAT, usage),
            output_srgb: create_tex(
                d,
                "output_srgb",
                width,
                height,
                TextureFormat::Rgba8Unorm,
                usage,
            ),
            impact_uniform_buf: create_uniform_buf::<ImpactUniform>(d, "vel-impact-u"),
            lut_uniform_buf: create_uniform_buf::<LutUniform>(d, "vel-lut-u"),
        }
    }
}

#[derive(Clone, Copy)]
enum FinalLinearStage {
    LinearA,
    LinearB,
    Interpolated,
    Blurred,
    DepthComposited,
    Impacted,
    Composited,
}

fn stage_texture(t: &ResolutionTargets, stage: FinalLinearStage) -> &Texture {
    match stage {
        FinalLinearStage::LinearA => &t.frames[0].linear,
        FinalLinearStage::LinearB => &t.frames[1].linear,
        FinalLinearStage::Interpolated => &t.interpolated,
        FinalLinearStage::Blurred => &t.blurred,
        FinalLinearStage::DepthComposited => &t.depth_composited,
        FinalLinearStage::Impacted => &t.post.impacted,
        FinalLinearStage::Composited => &t.post.composited,
    }
}

fn blend_mode_code(mode: LayerBlendMode) -> u32 {
    match mode {
        LayerBlendMode::Normal => 0,
        LayerBlendMode::Add => 1,
        LayerBlendMode::Screen => 2,
        LayerBlendMode::Multiply => 3,
        LayerBlendMode::Overlay => 4,
    }
}

fn has_active_blur(params: &FrameRenderParams) -> bool {
    if params.is_scene_cut || !params.motion_blur.enabled {
        return false;
    }
    let shutter = if params.motion_blur.shutter_angle.is_finite() {
        params.motion_blur.shutter_angle.clamp(0.0, 720.0)
    } else {
        180.0
    };
    let amount = if params.motion_blur.blur_amount.is_finite() {
        params.motion_blur.blur_amount.clamp(0.0, 4.0)
    } else {
        1.0
    };
    shutter > 0.5 && amount > 0.001
}

fn needs_second_frame(params: &FrameRenderParams) -> bool {
    if params.is_scene_cut {
        return false;
    }
    let has_blur = has_active_blur(params);
    let safe_phase = if params.phase.is_finite() {
        params.phase.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let has_interp = safe_phase > 0.01 && safe_phase < 0.99;
    has_blur || has_interp
}

fn shows_second_frame(params: &FrameRenderParams) -> bool {
    let safe_phase = if params.phase.is_finite() {
        params.phase.clamp(0.0, 1.0)
    } else {
        0.0
    };
    !needs_second_frame(params) && safe_phase >= 0.5
}

fn needs_impact_pass(impact: &EvaluatedImpactState) -> bool {
    let impact = impact.sanitized();
    (impact.glow_enabled && impact.glow_intensity > 0.001) || needs_spatial_transform(&impact)
}

fn needs_spatial_transform(impact: &EvaluatedImpactState) -> bool {
    (impact.zoom_scale - 1.0).abs() > 1e-4
        || impact.shake_x_px.abs() > 1e-3
        || impact.shake_y_px.abs() > 1e-3
        || impact.shake_rot_rad.abs() > 1e-4
        || impact.rgb_amount_px.abs() > 1e-3
        || (impact.flash_exposure_gain - 1.0).abs() > 1e-3
        || (impact.flash_contrast - 1.0).abs() > 1e-3
        || impact.flash_desaturate > 1e-3
        || impact.radial_blur_amount > 1e-4
}

fn create_lut_texture_3d(device: &wgpu::Device, queue: &wgpu::Queue, lut: &CubeLut3D) -> Texture {
    let n = lut.size.max(2);
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("vel-lut-3d"),
        size: Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: n,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D3,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        &lut.rgba8_data,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(n * 4),
            rows_per_image: Some(n),
        },
        Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: n,
        },
    );
    tex
}

fn create_tex_array(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    layers: u32,
    format: TextureFormat,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: layers.max(1),
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
    })
}

fn view_2d_array(texture: &Texture) -> TextureView {
    texture.create_view(&TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

fn build_composite_uniform(
    fit: ClampedScissorRect,
    width: u32,
    height: u32,
    placement: LayerPlacement,
    opacity: f32,
    blend_mode: LayerBlendMode,
    clear_base: bool,
) -> CompositeUniform {
    let finite_or = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let rot = finite_or(placement.rotation_rad, 0.0);
    let crop_min = [
        finite_or(placement.crop_min[0], 0.0).clamp(0.0, 1.0),
        finite_or(placement.crop_min[1], 0.0).clamp(0.0, 1.0),
    ];
    let crop_max = [
        finite_or(placement.crop_max[0], 1.0).clamp(crop_min[0], 1.0),
        finite_or(placement.crop_max[1], 1.0).clamp(crop_min[1], 1.0),
    ];
    CompositeUniform {
        opacity: finite_or(opacity, 1.0).clamp(0.0, 1.0),
        blend_mode: blend_mode_code(blend_mode),
        clear_base: u32::from(clear_base),
        is_placed: u32::from(placement != LayerPlacement::default()),
        fit_origin: [fit.x as f32, fit.y as f32],
        fit_size: [fit.width as f32, fit.height as f32],
        offset: [
            finite_or(placement.offset[0], 0.0) * width as f32,
            finite_or(placement.offset[1], 0.0) * height as f32,
        ],
        rotation: [rot.cos(), rot.sin()],
        crop_min,
        crop_max,
        scale: finite_or(placement.scale, 1.0).max(1e-3),
        gain: finite_or(placement.gain, 1.0).max(0.0),
        smear_px: finite_or(placement.smear, 0.0) * width as f32,
        glitch: finite_or(placement.glitch, 0.0).clamp(0.0, 1.0),
        glitch_seed: finite_or(placement.glitch_seed, 0.0),
        smear_y_px: finite_or(placement.smear_y, 0.0) * height as f32,
        radial_blur: finite_or(placement.radial_blur, 0.0).clamp(0.0, 0.8),
        flash_white: finite_or(placement.flash_white, 0.0).clamp(0.0, 4.0),
    }
}

fn pad_short_texture_data(width: u32, height: u32, bytes_per_pixel: u32, data: &[u8]) -> Vec<u8> {
    let bpp = bytes_per_pixel as usize;
    let dst_row = (width as usize).saturating_mul(bpp);
    let required = dst_row.saturating_mul(height as usize);
    let fill = if bytes_per_pixel == 2 { 128u8 } else { 0u8 };
    let mut padded = vec![fill; required];
    if bpp == 0 || width == 0 || height == 0 {
        return padded;
    }
    let copy_floor_2d = |src_w: usize, src_h: usize, out: &mut [u8]| {
        let src_row = src_w.saturating_mul(bpp);
        for y in 0..src_h {
            let src = &data[y * src_row..(y + 1) * src_row];
            let dst = &mut out[y * dst_row..(y + 1) * dst_row];
            dst[..src_row].copy_from_slice(src);
            if src_row < dst_row && src_row >= bpp {
                dst[src_row..dst_row].copy_from_slice(&src[src_row - bpp..src_row]);
            }
        }
        if src_h < height as usize && src_h > 0 {
            let prev_start = (src_h - 1) * dst_row;
            let last_start = src_h * dst_row;
            out.copy_within(prev_start..prev_start + dst_row, last_start);
        }
    };
    let w = width as usize;
    let h = height as usize;
    if w > 1 && h > 1 && data.len() == (w - 1).saturating_mul(bpp).saturating_mul(h - 1) {
        copy_floor_2d(w - 1, h - 1, &mut padded);
        return padded;
    }
    if w > 1 && data.len() == (w - 1).saturating_mul(bpp).saturating_mul(h) {
        copy_floor_2d(w - 1, h, &mut padded);
        return padded;
    }
    if h > 1 && data.len() == w.saturating_mul(bpp).saturating_mul(h - 1) {
        copy_floor_2d(w, h - 1, &mut padded);
        return padded;
    }
    let copy_len = data.len().min(required);
    padded[..copy_len].copy_from_slice(&data[..copy_len]);
    padded
}

fn upload_texture_2d_layer(
    queue: &wgpu::Queue,
    texture: &Texture,
    layer_index: u32,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
    data: &[u8],
) {
    let required = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(bytes_per_pixel as usize);
    let padded;
    let slice = if data.len() >= required {
        &data[..required]
    } else {
        padded = pad_short_texture_data(width, height, bytes_per_pixel, data);
        &padded
    };
    queue.write_texture(
        TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: Origin3d {
                x: 0,
                y: 0,
                z: layer_index,
            },
            aspect: TextureAspect::All,
        },
        slice,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * bytes_per_pixel),
            rows_per_image: Some(height),
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

fn create_tex(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn whole_texture(texture: &Texture) -> TexelCopyTextureInfo<'_> {
    TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: Origin3d::ZERO,
        aspect: TextureAspect::All,
    }
}

fn view(texture: &Texture) -> TextureView {
    texture.create_view(&TextureViewDescriptor::default())
}

fn create_uniform_buf<T: Pod>(device: &wgpu::Device, label: &str) -> wgpu::Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<T>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn compute_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    timer: &mut Option<GpuTimer>,
) -> ComputePass<'e> {
    encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("vel-compute-pass"),
        timestamp_writes: timer.as_mut().and_then(GpuTimer::next_pass),
    })
}

fn dispatch_pass(
    device: &wgpu::Device,
    pass: &mut ComputePass<'_>,
    pipeline: &ComputePipeline,
    entries: &[BindGroupEntry<'_>],
    dx: u32,
    dy: u32,
) {
    let layout = pipeline.get_bind_group_layout(0);
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("vel-pass-bg"),
        layout: &layout,
        entries,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.dispatch_workgroups(dx.max(1), dy.max(1), 1);
}

fn upload_texture_2d(
    queue: &wgpu::Queue,
    texture: &Texture,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
    data: &[u8],
) {
    let required = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(bytes_per_pixel as usize);
    let padded;
    let slice = if data.len() >= required {
        &data[..required]
    } else {
        padded = pad_short_texture_data(width, height, bytes_per_pixel, data);
        &padded
    };
    queue.write_texture(
        TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        slice,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * bytes_per_pixel),
            rows_per_image: Some(height),
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

fn readback_texture_2d(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &Texture,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
) -> Result<Vec<u8>, GpuError> {
    let unpadded_row = width
        .checked_mul(bytes_per_pixel)
        .ok_or_else(|| GpuError::DeviceRequest("readback row overflow".to_string()))?;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_row = unpadded_row
        .checked_next_multiple_of(align)
        .ok_or_else(|| GpuError::DeviceRequest("readback stride overflow".to_string()))?;
    let buffer_size = u64::from(padded_row)
        .checked_mul(u64::from(height))
        .ok_or_else(|| GpuError::DeviceRequest("readback buffer overflow".to_string()))?;

    let staging = device.create_buffer(&BufferDescriptor {
        label: Some("vel-readback"),
        size: buffer_size,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("vel-readback-encoder"),
    });
    encoder.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &staging,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device
        .poll(PollType::wait_indefinitely())
        .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
    rx.recv()
        .map_err(|err| GpuError::DeviceRequest(err.to_string()))?
        .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|err| GpuError::DeviceRequest(err.to_string()))?;
    let cap = usize::try_from(u64::from(unpadded_row).saturating_mul(u64::from(height)))
        .map_err(|_| GpuError::DeviceRequest("readback capacity overflow".to_string()))?;
    let mut out = Vec::with_capacity(cap);
    for row in 0..height as usize {
        let start = row * padded_row as usize;
        let end = start + unpadded_row as usize;
        out.extend_from_slice(&mapped[start..end]);
    }
    drop(mapped);
    staging.unmap();
    Ok(out)
}

fn count_non_finite_rgba16f(bytes: &[u8]) -> usize {
    let mut bad_pixels = 0usize;
    for px in bytes.as_chunks::<8>().0 {
        let mut is_bad = false;
        for ch in px.as_chunks::<2>().0 {
            let bits = u16::from_le_bytes([ch[0], ch[1]]);
            let exp = (bits >> 10) & 0x1F;
            if exp == 0x1F {
                is_bad = true;
                break;
            }
        }
        if is_bad {
            bad_pixels += 1;
        }
    }
    bad_pixels
}

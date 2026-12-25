use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use vel_schema::ViewportBounds;
use wgpu::{
    AddressMode, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindingResource, BlendState,
    Buffer, BufferDescriptor, BufferUsages, Color, ColorTargetState, ColorWrites,
    CommandEncoderDescriptor, CompositeAlphaMode, CurrentSurfaceTexture, Extent3d, FilterMode,
    FragmentState, LoadOp, MipmapFilterMode, MultisampleState, Operations, Origin3d,
    PipelineCompilationOptions, PresentMode, PrimitiveState, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerDescriptor,
    ShaderModuleDescriptor, ShaderSource, StoreOp, Surface, SurfaceConfiguration,
    TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect, TextureDescriptor,
    TextureDimension, TextureFormat, TextureUsages, TextureView, TextureViewDescriptor,
    VertexState,
};

use crate::GpuError;
use crate::context::GpuContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentStatus {
    Presented,
    Outdated,
    DeviceLost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClampedScissorRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageStyle {
    pub background: [f32; 3],
    pub matte: [f32; 3],
    pub corner_radius: f32,
}

impl Default for StageStyle {
    fn default() -> Self {
        Self {
            background: [8.0 / 255.0, 10.0 / 255.0, 14.0 / 255.0],
            matte: [18.0 / 255.0, 23.0 / 255.0, 34.0 / 255.0],
            corner_radius: 0.022,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StageView {
    pub zoom: Option<f32>,
    pub pan_px: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct StageUniform {
    uv_origin: [f32; 2],
    uv_size: [f32; 2],
    matte: [f32; 3],
    corner_radius: f32,
}

struct StageLayout {
    visible: ClampedScissorRect,
    uv_origin: [f32; 2],
    uv_size: [f32; 2],
}

fn layout_stage(
    container: ClampedScissorRect,
    content: (u32, u32),
    sequence: (u32, u32),
    view: StageView,
) -> Option<StageLayout> {
    let Some(zoom) = view.zoom.filter(|z| z.is_finite() && *z > 0.0) else {
        return Some(StageLayout {
            visible: compute_aspect_fit_rect(container, content.0, content.1),
            uv_origin: [0.0; 2],
            uv_size: [1.0; 2],
        });
    };
    let axis = |start: u32, length: u32, content: u32, pan: f32| {
        let size = (content.max(1) as f32 * zoom).clamp(1.0, 1e7);
        let slack = ((size - length as f32) / 2.0).max(0.0);
        let safe_pan = if pan.is_finite() { pan } else { 0.0 };
        let origin = start as f32 + (length as f32 - size) / 2.0 + safe_pan.clamp(-slack, slack);
        let low = origin.max(start as f32).round();
        let high = (origin + size).min((start + length) as f32).round();
        (high > low).then(|| {
            (
                low as u32,
                (high - low) as u32,
                ((low - origin) / size).clamp(0.0, 1.0),
                ((high - low) / size).clamp(0.0, 1.0),
            )
        })
    };
    let (x, width, u0, us) = axis(container.x, container.width, sequence.0, view.pan_px[0])?;
    let (y, height, v0, vs) = axis(container.y, container.height, sequence.1, view.pan_px[1])?;
    Some(StageLayout {
        visible: ClampedScissorRect {
            x,
            y,
            width,
            height,
        },
        uv_origin: [u0, v0],
        uv_size: [us, vs],
    })
}

pub fn clamp_viewport_to_surface(
    bounds: &ViewportBounds,
    surface_width: u32,
    surface_height: u32,
) -> Option<ClampedScissorRect> {
    if surface_width == 0 || surface_height == 0 {
        return None;
    }
    let (px, py, pw, ph) = bounds.physical_rect();
    if pw == 0 || ph == 0 {
        return None;
    }
    let x = px.min(surface_width.saturating_sub(1));
    let y = py.min(surface_height.saturating_sub(1));
    let width = pw.min(surface_width.saturating_sub(x));
    let height = ph.min(surface_height.saturating_sub(y));
    if width == 0 || height == 0 {
        return None;
    }
    Some(ClampedScissorRect {
        x,
        y,
        width,
        height,
    })
}

pub fn compute_aspect_fit_rect(
    container: ClampedScissorRect,
    content_w: u32,
    content_h: u32,
) -> ClampedScissorRect {
    let cw = content_w.max(1) as f64;
    let ch = content_h.max(1) as f64;
    let bw = container.width.max(1) as f64;
    let bh = container.height.max(1) as f64;
    let scale = (bw / cw).min(bh / ch);
    let fit_w = (cw * scale).round().clamp(1.0, bw) as u32;
    let fit_h = (ch * scale).round().clamp(1.0, bh) as u32;
    let off_x = container.x + (container.width.saturating_sub(fit_w)) / 2;
    let off_y = container.y + (container.height.saturating_sub(fit_h)) / 2;
    ClampedScissorRect {
        x: off_x,
        y: off_y,
        width: fit_w,
        height: fit_h,
    }
}

pub struct SurfacePresenter {
    ctx: Arc<GpuContext>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    pipeline: RenderPipeline,
    bind_group_layout: BindGroupLayout,
    sampler: Sampler,
    frame_texture: Texture,
    frame_view: TextureView,
    _black_texture: Texture,
    black_view: TextureView,
    frame_width: u32,
    frame_height: u32,
    stage_buffer: Buffer,
    style: StageStyle,
    view: StageView,
}

impl SurfacePresenter {
    pub fn set_stage(&mut self, style: StageStyle, view: StageView) {
        self.style = style;
        self.view = view;
    }

    pub fn new_for_surface(
        ctx: Arc<GpuContext>,
        surface: Surface<'static>,
        surface_width: u32,
        surface_height: u32,
    ) -> Result<Self, GpuError> {
        let caps = surface.get_capabilities(&ctx.adapter);
        let mut config = surface
            .get_default_config(&ctx.adapter, surface_width.max(1), surface_height.max(1))
            .ok_or(GpuError::AdapterNotFound)?;

        if let Some(linear_fmt) = caps
            .formats
            .iter()
            .copied()
            .find(|f| *f == f.remove_srgb_suffix())
        {
            config.format = linear_fmt;
        }
        if caps.alpha_modes.contains(&CompositeAlphaMode::Opaque) {
            config.alpha_mode = CompositeAlphaMode::Opaque;
        }
        config.present_mode = PresentMode::Fifo;
        let format = config.format;
        surface.configure(&ctx.device, &config);

        let shader = ctx.device.create_shader_module(ShaderModuleDescriptor {
            label: Some("viewport_blit"),
            source: ShaderSource::Wgsl(include_str!("../shaders/viewport_blit.wgsl").into()),
        });

        let pipeline = ctx
            .device
            .create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("viewport_blit_pipeline"),
                layout: None,
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: PipelineCompilationOptions::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: Some(BlendState::REPLACE),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let sampler = ctx.device.create_sampler(&SamplerDescriptor {
            label: Some("viewport_sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let frame_texture = create_upload_texture(&ctx.device, 2, 2);
        let black_texture = create_upload_texture(&ctx.device, 2, 2);
        let black_pixels = [0u8, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255];
        ctx.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &black_texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &black_pixels,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(2),
            },
            Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
        );

        let stage_buffer = ctx.device.create_buffer(&BufferDescriptor {
            label: Some("viewport_stage"),
            size: std::mem::size_of::<StageUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group_layout = pipeline.get_bind_group_layout(0);
        let frame_view = frame_texture.create_view(&TextureViewDescriptor::default());
        let black_view = black_texture.create_view(&TextureViewDescriptor::default());

        Ok(Self {
            stage_buffer,
            style: StageStyle::default(),
            view: StageView::default(),
            ctx,
            surface,
            config,
            pipeline,
            bind_group_layout,
            sampler,
            frame_texture,
            frame_view,
            _black_texture: black_texture,
            black_view,
            frame_width: 2,
            frame_height: 2,
        })
    }

    pub fn resize_surface(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.config.width == w && self.config.height == h {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.ctx.device, &self.config);
    }

    pub fn upload_frame_rgba8(&mut self, width: u32, height: u32, rgba8: &[u8]) {
        let w = width.max(1);
        let h = height.max(1);
        if self.frame_width != w || self.frame_height != h {
            self.frame_texture = create_upload_texture(&self.ctx.device, w, h);
            self.frame_view = self
                .frame_texture
                .create_view(&TextureViewDescriptor::default());
            self.frame_width = w;
            self.frame_height = h;
        }
        let required = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if rgba8.len() < required {
            return;
        }
        self.ctx.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.frame_texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &rgba8[..required],
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }

    pub fn present_in_bounds(
        &mut self,
        bounds: &ViewportBounds,
        has_frame: bool,
        seq_width: u32,
        seq_height: u32,
    ) -> PresentStatus {
        let frame_view = has_frame.then(|| self.frame_view.clone());
        let src = frame_view
            .as_ref()
            .map(|v| (v, self.frame_width, self.frame_height));
        self.present_texture_view(bounds, src, seq_width, seq_height)
    }

    pub fn present_texture_view(
        &mut self,
        bounds: &ViewportBounds,
        frame_source: Option<(&wgpu::TextureView, u32, u32)>,
        seq_width: u32,
        seq_height: u32,
    ) -> PresentStatus {
        let output = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(tex) | CurrentSurfaceTexture::Suboptimal(tex) => tex,
            CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.ctx.device, &self.config);
                return PresentStatus::Outdated;
            }
            CurrentSurfaceTexture::Lost | CurrentSurfaceTexture::Validation => {
                self.surface.configure(&self.ctx.device, &self.config);
                return PresentStatus::DeviceLost;
            }
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                return PresentStatus::Presented;
            }
        };

        let target_view = output
            .texture
            .create_view(&TextureViewDescriptor::default());
        let (frame_view, content_w, content_h) = match frame_source {
            Some((v, fw, fh)) => (v, fw.max(16), fh.max(16)),
            None => (&self.black_view, seq_width.max(16), seq_height.max(16)),
        };
        let bg = self.ctx.device.create_bind_group(&BindGroupDescriptor {
            label: Some("viewport_blit_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(frame_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: self.stage_buffer.as_entire_binding(),
                },
            ],
        });

        let layout = clamp_viewport_to_surface(bounds, self.config.width, self.config.height)
            .and_then(|container| {
                layout_stage(
                    container,
                    (content_w, content_h),
                    (seq_width.max(16), seq_height.max(16)),
                    self.view,
                )
            });
        if let Some(layout) = &layout {
            self.ctx.queue.write_buffer(
                &self.stage_buffer,
                0,
                bytemuck::bytes_of(&StageUniform {
                    uv_origin: layout.uv_origin,
                    uv_size: layout.uv_size,
                    matte: self.style.matte,
                    corner_radius: self.style.corner_radius,
                }),
            );
        }
        let [red, green, blue] = self.style.background.map(f64::from);

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("viewport_present_encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("viewport_present_pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color {
                            r: red,
                            g: green,
                            b: blue,
                            a: 1.0,
                        }),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            if let Some(StageLayout { visible: fit, .. }) = layout {
                pass.set_viewport(
                    fit.x as f32,
                    fit.y as f32,
                    fit.width as f32,
                    fit.height as f32,
                    0.0,
                    1.0,
                );
                pass.set_scissor_rect(fit.x, fit.y, fit.width, fit.height);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.draw(0..3, 0..1);
            }
        }

        self.ctx.queue.submit(Some(encoder.finish()));
        self.ctx.queue.present(output);
        PresentStatus::Presented
    }
}

fn create_upload_texture(device: &wgpu::Device, width: u32, height: u32) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("viewport_frame_tex"),
        size: Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTAINER: ClampedScissorRect = ClampedScissorRect {
        x: 100,
        y: 50,
        width: 800,
        height: 600,
    };

    fn zoomed(zoom: f32, pan_px: [f32; 2]) -> StageLayout {
        let view = StageView {
            zoom: Some(zoom),
            pan_px,
        };
        layout_stage(CONTAINER, (960, 540), (1920, 1080), view).expect("visible stage")
    }

    #[test]
    fn zoom_is_relative_to_the_sequence_and_centres_small_content() {
        let layout = zoomed(0.25, [500.0, 500.0]);
        assert_eq!(
            layout.visible,
            ClampedScissorRect {
                x: 260,
                y: 215,
                width: 480,
                height: 270
            }
        );
        assert_eq!(layout.uv_size, [1.0, 1.0]);
    }

    #[test]
    fn oversized_content_fills_the_container_and_pan_stops_at_the_edge() {
        let layout = zoomed(1.0, [10_000.0, 0.0]);
        assert_eq!(layout.visible, CONTAINER);
        assert!(layout.uv_origin[0].abs() < 1e-4);
        assert!((layout.uv_size[0] - 800.0 / 1920.0).abs() < 1e-4);

        let fallback = layout_stage(
            CONTAINER,
            (960, 540),
            (1920, 1080),
            StageView {
                zoom: Some(f32::NAN),
                pan_px: [f32::NAN, f32::INFINITY],
            },
        )
        .expect("nan zoom falls back to aspect fit");
        assert_eq!(fallback.uv_size, [1.0, 1.0]);

        let nan_pan = zoomed(1.0, [f32::NAN, f32::INFINITY]);
        assert!(nan_pan.uv_origin.iter().all(|v| v.is_finite()));
        assert!(nan_pan.uv_size.iter().all(|v| v.is_finite()));
    }
}

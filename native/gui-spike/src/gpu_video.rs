//! Rendering path B: persistent wgpu textures per stream (R8 planes for I420, R8 + RG8 for
//! NV12). Each new frame overwrites the planes with `Queue::write_texture`; the textures are
//! created once per stream and only recreated if the resolution or pixel format changes.
//! An `egui_wgpu` paint callback draws the stream with a YUV -> RGB fragment shader directly
//! into egui's render pass, including the rounded tile corners.

use std::num::NonZeroU64;
use std::sync::Arc;

use eframe::egui_wgpu::{CallbackResources, CallbackTrait};
use eframe::egui_wgpu::wgpu;

use crate::convert::coefficients;
use crate::synth::{Matrix, PixelFormat, YuvFrame};

/// Size of one per-draw uniform slot (= the usual `min_uniform_buffer_offset_alignment`).
const SLOT: u64 = 256;
const PARAMS_SIZE: u64 = 48;
pub const MAX_DRAWS: usize = 64;

const SHADER: &str = r#"
struct Params {
    clip: vec4<f32>,  // rounded clip rect in framebuffer pixels: x0, y0, x1, y1
    misc: vec4<f32>,  // x: corner radius px, y: 1 = NV12, z: 1 = mirror, w: 1 = sRGB target
    coef: vec4<f32>,  // Cr->R, Cb->G, Cr->G, Cb->B
};

@group(0) @binding(0) var t_y: texture_2d<f32>;
@group(0) @binding(1) var t_u: texture_2d<f32>;
@group(0) @binding(2) var t_v: texture_2d<f32>;
@group(0) @binding(3) var s_linear: sampler;
@group(0) @binding(4) var<uniform> p: Params;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// Full-viewport quad as a 4-vertex triangle strip; egui sets the viewport to the callback rect.
@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let x = f32(vi & 1u);
    let y = f32(vi >> 1u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(mix(x, 1.0 - x, p.misc.z), y);
    return out;
}

fn rounded_rect_sdf(q_in: vec2<f32>, rect: vec4<f32>, r: f32) -> f32 {
    let center = (rect.xy + rect.zw) * 0.5;
    let half = (rect.zw - rect.xy) * 0.5;
    let q = abs(q_in - center) - half + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let yv = textureSample(t_y, s_linear, in.uv).r;
    let su = textureSample(t_u, s_linear, in.uv);
    let sv = textureSample(t_v, s_linear, in.uv);
    let cbcr = select(vec2<f32>(su.r, sv.r), su.rg, p.misc.y > 0.5);
    // Limited range ("TV") YUV.
    let y = (yv * 255.0 - 16.0) / 219.0;
    let cb = (cbcr.x * 255.0 - 128.0) / 224.0;
    let cr = (cbcr.y * 255.0 - 128.0) / 224.0;
    var rgb = clamp(
        vec3<f32>(y + p.coef.x * cr, y - p.coef.y * cb - p.coef.z * cr, y + p.coef.w * cb),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    if (p.misc.w > 0.5) {
        rgb = srgb_to_linear(rgb);
    }
    // Anti-aliased rounded corners; output is premultiplied like egui's own shader.
    let d = rounded_rect_sdf(in.pos.xy, p.clip, p.misc.x);
    let a = clamp(0.5 - d, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}
"#;

struct GpuStream {
    format: PixelFormat,
    width: u32,
    height: u32,
    y: wgpu::Texture,
    u: wgpu::Texture,
    v: Option<wgpu::Texture>,
    bind_group: wgpu::BindGroup,
}

/// GPU resources of path B, stored in `egui_wgpu::Renderer::callback_resources`.
pub struct GpuVideo {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    params_cpu: Vec<u8>,
    streams: Vec<Option<GpuStream>>,
    srgb_target: bool,
    /// Number of texture (re)allocations, to prove that steady state allocates nothing.
    pub texture_allocations: u64,
    /// Batched upload: all planes of a UI frame go through one staging allocation.
    pub batched: bool,
    pending: Vec<(usize, Arc<YuvFrame>)>,
    upload_buffer: Option<wgpu::Buffer>,
}

/// Where one plane lives in the batched upload buffer.
struct Region {
    stream: usize,
    plane: usize,
    offset: u64,
    stride: u32,
    row_bytes: u32,
    texels: [u32; 2],
}

/// (bytes per row, rows, texels per row) of plane `p` of `f` (0 = Y, 1 = U or UV, 2 = V).
fn plane_shape(f: &YuvFrame, p: usize) -> Option<(u32, u32, u32)> {
    let (w, h) = (f.width, f.height);
    match (f.format, p) {
        (_, 0) => Some((w, h, w)),
        (PixelFormat::I420, 1 | 2) => Some((w / 2, h / 2, w / 2)),
        (PixelFormat::Nv12, 1) => Some((w, h / 2, w / 2)),
        _ => None,
    }
}

fn plane_data(f: &YuvFrame, p: usize) -> &[u8] {
    match p {
        0 => &f.y,
        1 => &f.u,
        _ => &f.v,
    }
}

/// Per-draw parameters (one uniform slot each).
#[derive(Clone, Copy, Debug)]
pub struct DrawParams {
    /// Rounded rect used for the corner mask, in framebuffer pixels.
    pub clip_px: [f32; 4],
    pub radius_px: f32,
    pub mirror: bool,
    pub format: PixelFormat,
    pub matrix: Matrix,
}

impl GpuVideo {
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("yuv_video"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                multisampled: false,
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("yuv_video_bgl"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(PARAMS_SIZE),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("yuv_video_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("yuv_video_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    // Same premultiplied blending as egui.
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("yuv_video_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("yuv_video_params"),
            size: SLOT * MAX_DRAWS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            layout,
            sampler,
            params,
            params_cpu: Vec::with_capacity((SLOT as usize) * MAX_DRAWS),
            streams: Vec::new(),
            srgb_target: target_format.is_srgb(),
            texture_allocations: 0,
            batched: true,
            pending: Vec::new(),
            upload_buffer: None,
        }
    }

    pub fn has_stream(&self, index: usize) -> bool {
        matches!(self.streams.get(index), Some(Some(_)))
    }

    /// Releases all per-stream textures (when switching to another rendering path).
    pub fn clear(&mut self) {
        self.streams.clear();
        self.pending.clear();
    }

    /// Uploads the planes of `frame` into the persistent textures of stream `index`
    /// (batched: queued until [`Self::flush`]). Returns the number of bytes.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        index: usize,
        frame: &Arc<YuvFrame>,
    ) -> usize {
        if self.batched {
            self.ensure_stream(device, index, frame);
            self.pending.push((index, frame.clone()));
            frame.byte_len()
        } else {
            self.upload_planes(device, queue, index, frame)
        }
    }

    fn ensure_stream(&mut self, device: &wgpu::Device, index: usize, frame: &YuvFrame) {
        if self.streams.len() <= index {
            self.streams.resize_with(index + 1, || None);
        }
        let fits = self.streams[index].as_ref().is_some_and(|s| {
            s.format == frame.format && s.width == frame.width && s.height == frame.height
        });
        if !fits {
            self.streams[index] = Some(self.create_stream(device, frame));
            self.texture_allocations += 1;
        }
    }

    /// Batched upload of all queued frames: one `write_buffer_with` staging allocation
    /// (rows padded to the 256-byte copy alignment), then one `copy_buffer_to_texture` per
    /// plane in a single command buffer. `Queue::write_texture` instead allocates and maps a
    /// staging buffer for every plane.
    pub fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.pending.is_empty() {
            return;
        }
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let mut regions = Vec::with_capacity(self.pending.len() * 3);
        let mut total = 0u64;
        for (k, (stream, f)) in self.pending.iter().enumerate() {
            for p in 0..3 {
                if let Some((row_bytes, rows, texels)) = plane_shape(f, p) {
                    let stride = row_bytes.div_ceil(align) * align;
                    regions.push((k, Region { stream: *stream, plane: p, offset: total, stride, row_bytes, texels: [texels, rows] }));
                    total += u64::from(stride) * u64::from(rows);
                }
            }
        }
        let needs_new = self.upload_buffer.as_ref().is_none_or(|b| b.size() < total);
        if needs_new {
            self.upload_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("video_upload"),
                size: total.next_power_of_two(),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }));
        }
        let buffer = self.upload_buffer.as_ref().expect("upload buffer");
        {
            let Some(size) = NonZeroU64::new(total) else { return };
            let Some(mut view) = queue.write_buffer_with(buffer, 0, size) else { return };
            for (k, r) in &regions {
                let data = plane_data(&self.pending[*k].1, r.plane);
                let row = r.row_bytes as usize;
                for (y, src) in data.chunks_exact(row).take(r.texels[1] as usize).enumerate() {
                    let dst = r.offset as usize + y * r.stride as usize;
                    view.slice(dst..dst + row).copy_from_slice(src);
                }
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("video_upload") });
        for (_, r) in &regions {
            let Some(Some(s)) = self.streams.get(r.stream) else { continue };
            let texture = match r.plane {
                0 => &s.y,
                1 => &s.u,
                _ => s.v.as_ref().unwrap_or(&s.u),
            };
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: r.offset,
                        bytes_per_row: Some(r.stride),
                        rows_per_image: Some(r.texels[1]),
                    },
                },
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d { width: r.texels[0], height: r.texels[1], depth_or_array_layers: 1 },
            );
        }
        queue.submit([encoder.finish()]);
        self.pending.clear();
    }

    /// Unbatched upload: one `queue.write_texture` per plane.
    fn upload_planes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        index: usize,
        frame: &YuvFrame,
    ) -> usize {
        self.ensure_stream(device, index, frame);
        let s = self.streams[index].as_ref().expect("stream textures");
        let (w, h) = (frame.width, frame.height);
        write_plane(queue, &s.y, &frame.y, w, h, 1);
        match frame.format {
            PixelFormat::I420 => {
                write_plane(queue, &s.u, &frame.u, w / 2, h / 2, 1);
                if let Some(v) = &s.v {
                    write_plane(queue, v, &frame.v, w / 2, h / 2, 1);
                }
            }
            PixelFormat::Nv12 => write_plane(queue, &s.u, &frame.u, w / 2, h / 2, 2),
        }
        frame.byte_len()
    }

    fn create_stream(&self, device: &wgpu::Device, frame: &YuvFrame) -> GpuStream {
        let (w, h) = (frame.width, frame.height);
        let plane = |label: &str, w: u32, h: u32, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let y = plane("video_y", w, h, wgpu::TextureFormat::R8Unorm);
        let (u, v) = match frame.format {
            PixelFormat::I420 => (
                plane("video_u", w / 2, h / 2, wgpu::TextureFormat::R8Unorm),
                Some(plane("video_v", w / 2, h / 2, wgpu::TextureFormat::R8Unorm)),
            ),
            PixelFormat::Nv12 => (plane("video_uv", w / 2, h / 2, wgpu::TextureFormat::Rg8Unorm), None),
        };
        let view = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        let (yv, uv) = (view(&y), view(&u));
        let vv = v.as_ref().map_or_else(|| view(&u), view);
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("yuv_video_bg"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&yv) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&uv) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&vv) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.params,
                        offset: 0,
                        size: NonZeroU64::new(PARAMS_SIZE),
                    }),
                },
            ],
        });
        GpuStream { format: frame.format, width: w, height: h, y, u, v, bind_group }
    }

    /// Writes the per-draw uniforms of this frame (one `queue.write_buffer`).
    pub fn write_params(&mut self, queue: &wgpu::Queue, draws: &[DrawParams]) {
        let n = draws.len().min(MAX_DRAWS);
        if n == 0 {
            return;
        }
        self.params_cpu.clear();
        self.params_cpu.resize(n * SLOT as usize, 0);
        for (i, d) in draws.iter().take(n).enumerate() {
            let coef = coefficients(d.matrix);
            let values: [f32; 12] = [
                d.clip_px[0],
                d.clip_px[1],
                d.clip_px[2],
                d.clip_px[3],
                d.radius_px,
                f32::from(u8::from(d.format == PixelFormat::Nv12)),
                f32::from(u8::from(d.mirror)),
                f32::from(u8::from(self.srgb_target)),
                coef[0],
                coef[1],
                coef[2],
                coef[3],
            ];
            let slot = &mut self.params_cpu[i * SLOT as usize..];
            for (j, v) in values.iter().enumerate() {
                slot[j * 4..j * 4 + 4].copy_from_slice(&v.to_ne_bytes());
            }
        }
        queue.write_buffer(&self.params, 0, &self.params_cpu);
    }
}

fn write_plane(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8], w: u32, h: u32, bpp: u32) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * bpp), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

/// Paint callback for one video rectangle.
pub struct VideoCallback {
    pub stream: usize,
    pub slot: u32,
}

impl CallbackTrait for VideoCallback {
    fn paint(
        &self,
        _info: eframe::egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(video) = resources.get::<GpuVideo>() else { return };
        let Some(Some(stream)) = video.streams.get(self.stream) else { return };
        render_pass.set_pipeline(&video.pipeline);
        render_pass.set_bind_group(0, &stream.bind_group, &[self.slot * SLOT as u32]);
        render_pass.draw(0..4, 0..1);
    }
}

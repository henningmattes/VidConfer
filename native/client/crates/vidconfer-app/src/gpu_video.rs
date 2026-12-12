//! Video rendering (gui-spike path B): persistent wgpu textures per stream (R8 planes Y, U, V),
//! YUV → RGB, mirroring and rounded corners in a WGSL shader, drawn with an `egui_wgpu` paint
//! callback inside egui's render pass so that overlays (name, microphone) lie on top. Textures
//! are only recreated when a stream changes its resolution. Direct3D 12 is the Windows backend.

use std::collections::HashMap;
use std::num::NonZeroU64;

use eframe::egui_wgpu::wgpu;
use eframe::egui_wgpu::{CallbackResources, CallbackTrait};
use vidconfer_core::YuvFrame;

const SLOT: u64 = 256;
const PARAMS_SIZE: u64 = 48;
pub const MAX_DRAWS: usize = 96;

const SHADER: &str = r#"
struct Params {
    clip: vec4<f32>,  // rounded clip rect in framebuffer pixels: x0, y0, x1, y1
    misc: vec4<f32>,  // x: corner radius px, y: unused, z: 1 = mirror, w: 1 = sRGB target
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
    let uv = textureSample(t_u, s_linear, in.uv).r;
    let vv = textureSample(t_v, s_linear, in.uv).r;
    let y = (yv * 255.0 - 16.0) / 219.0;
    let cb = (uv * 255.0 - 128.0) / 224.0;
    let cr = (vv * 255.0 - 128.0) / 224.0;
    var rgb = clamp(
        vec3<f32>(y + p.coef.x * cr, y - p.coef.y * cb - p.coef.z * cr, y + p.coef.w * cb),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    if (p.misc.w > 0.5) {
        rgb = srgb_to_linear(rgb);
    }
    let d = rounded_rect_sdf(in.pos.xy, p.clip, p.misc.x);
    let a = clamp(0.5 - d, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}
"#;

/// Cr->R, Cb->G, Cr->G, Cb->B for BT.601 limited range (WebRTC's software decoders and the
/// camera pipeline).
fn coefficients() -> [f32; 4] {
    let (kr, kb) = (0.299f32, 0.114f32);
    let kg = 1.0 - kr - kb;
    [2.0 * (1.0 - kr), 2.0 * (1.0 - kb) * kb / kg, 2.0 * (1.0 - kr) * kr / kg, 2.0 * (1.0 - kb)]
}

struct GpuStream {
    width: u32,
    height: u32,
    y: wgpu::Texture,
    u: wgpu::Texture,
    v: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    sequence: u64,
    used: bool,
}

pub struct GpuVideo {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    params_cpu: Vec<u8>,
    streams: HashMap<usize, GpuStream>,
    srgb_target: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct DrawParams {
    pub clip_px: [f32; 4],
    pub radius_px: f32,
    pub mirror: bool,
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
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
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
        GpuVideo {
            pipeline,
            layout,
            sampler,
            params,
            params_cpu: Vec::with_capacity(SLOT as usize * MAX_DRAWS),
            streams: HashMap::new(),
            srgb_target: target_format.is_srgb(),
        }
    }

    /// Marks all streams unused; `upload` marks the ones drawn this frame.
    pub fn begin_frame(&mut self) {
        for s in self.streams.values_mut() {
            s.used = false;
        }
    }

    /// Frees textures of streams not drawn in this frame (participants who left).
    pub fn end_frame(&mut self) {
        self.streams.retain(|_, s| s.used);
    }

    /// Uploads `frame` for stream `key` unless that sequence is already on the GPU.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, key: usize, sequence: u64, frame: &YuvFrame) {
        let fits = self.streams.get(&key).is_some_and(|s| s.width == frame.width && s.height == frame.height);
        if !fits {
            let stream = self.create_stream(device, frame.width, frame.height);
            self.streams.insert(key, stream);
        }
        let stream = self.streams.get_mut(&key).expect("stream");
        stream.used = true;
        if stream.sequence == sequence && fits {
            return;
        }
        stream.sequence = sequence;
        let (cw, ch) = (frame.chroma_width(), frame.chroma_height());
        write_plane(queue, &stream.y, &frame.y, frame.width, frame.height);
        write_plane(queue, &stream.u, &frame.u, cw, ch);
        write_plane(queue, &stream.v, &frame.v, cw, ch);
    }

    pub fn has(&self, key: usize) -> bool {
        self.streams.contains_key(&key)
    }

    fn create_stream(&self, device: &wgpu::Device, w: u32, h: u32) -> GpuStream {
        let plane = |label: &str, w: u32, h: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let y = plane("video_y", w, h);
        let u = plane("video_u", w.div_ceil(2), h.div_ceil(2));
        let v = plane("video_v", w.div_ceil(2), h.div_ceil(2));
        let view = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        let (yv, uv, vv) = (view(&y), view(&u), view(&v));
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
        GpuStream { width: w, height: h, y, u, v, bind_group, sequence: 0, used: true }
    }

    pub fn write_params(&mut self, queue: &wgpu::Queue, draws: &[DrawParams]) {
        let n = draws.len().min(MAX_DRAWS);
        if n == 0 {
            return;
        }
        self.params_cpu.clear();
        self.params_cpu.resize(n * SLOT as usize, 0);
        let coef = coefficients();
        for (i, d) in draws.iter().take(n).enumerate() {
            let values: [f32; 12] = [
                d.clip_px[0],
                d.clip_px[1],
                d.clip_px[2],
                d.clip_px[3],
                d.radius_px,
                0.0,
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

fn write_plane(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8], w: u32, h: u32) {
    if w == 0 || h == 0 || data.len() < (w * h) as usize {
        return;
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

/// Paint callback for one video rectangle.
pub struct VideoCallback {
    pub key: usize,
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
        let Some(stream) = video.streams.get(&self.key) else { return };
        render_pass.set_pipeline(&video.pipeline);
        render_pass.set_bind_group(0, &stream.bind_group, &[self.slot * SLOT as u32]);
        render_pass.draw(0..4, 0..1);
    }
}

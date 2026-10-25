//! Highlights multiplied with the page under them, as a highlighter
//! marks paper and as PDF viewers draw highlight annotations: white turns
//! the highlight's colour while text stays as dark as it was. egui only
//! blends over, which would tint the text, so this draws with wgpu.

use std::sync::OnceLock;

use eframe::egui::{self, Pos2};
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor};
use eframe::wgpu::{self, util::DeviceExt as _};

const SHADER: &str = "
struct Vertex {
    @location(0) pos: vec2<f32>,
    @location(1) color: vec3<f32>,
};

struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs_main(v: Vertex) -> Out {
    return Out(vec4<f32>(v.pos, 0.0, 1.0), v.color);
}

@fragment
fn fs_main(o: Out) -> @location(0) vec4<f32> {
    return vec4<f32>(o.color, 1.0);
}
";

/// Floats in a vertex: a position in clip space, then a colour.
const VERTEX_LEN: usize = 5;

struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    /// Whether the window takes linear colours.
    linear: bool,
}

/// Makes the pipeline that `Highlights` draw with.
pub fn install(rs: &RenderState) {
    let shader = rs.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("multiply"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline = rs.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("multiply"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: (VERTEX_LEN * 4) as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x3],
            })],
            compilation_options: Default::default(),
        },
        primitive: wgpu::PrimitiveState::default(),
        // As egui's own pipeline with eframe's default options: no depth
        // buffer and no multisampling.
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: rs.target_format,
                // The colour drawn times the colour there; alpha kept.
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Dst,
                        dst_factor: wgpu::BlendFactor::Zero,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    });
    let linear = rs.target_format.is_srgb();
    rs.renderer.write().callback_resources.insert(Pipeline { pipeline, linear });
}

/// Quads in screen points, each multiplied with its colour.
#[derive(Default)]
pub struct Highlights {
    quads: Vec<([Pos2; 4], [f32; 3])>,
    /// How many times each place is drawn, to blur it; 0 means once.
    times: u32,
    vertices: OnceLock<(wgpu::Buffer, u32)>,
}

impl Highlights {
    /// Highlights each drawn `times` times, by the colour's `times`th
    /// root, so that where all cover a place it is multiplied by the
    /// colour once.
    pub fn times(times: u32) -> Self {
        Highlights { times, ..Default::default() }
    }

    pub fn push(&mut self, corners: [Pos2; 4], color: [f32; 3]) {
        self.quads.push((corners, color));
    }

    pub fn is_empty(&self) -> bool {
        self.quads.is_empty()
    }

    /// The shape drawing these, clipped to `clip`.
    pub fn shape(self, clip: egui::Rect) -> egui::Shape {
        egui::Shape::Callback(egui_wgpu::Callback::new_paint_callback(clip, self))
    }
}

impl CallbackTrait for Highlights {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // Left without vertices, as wgpu panics on an empty vertex buffer.
        if self.quads.is_empty() {
            return Vec::new();
        }
        let Some(p) = resources.get::<Pipeline>() else { return Vec::new() };
        let [w, h] = screen.size_in_pixels.map(|v| v as f32 / screen.pixels_per_point);
        let clip = |q: Pos2| [q.x / w * 2.0 - 1.0, 1.0 - q.y / h * 2.0];
        let mut data = Vec::with_capacity(self.quads.len() * 6 * VERTEX_LEN);
        // A colour as given and as drawn: a quad drawn many times to blur
        // it comes as many times in a row.
        let mut last: Option<([f32; 3], [f32; 3])> = None;
        for (corners, given) in &self.quads {
            let color = match last {
                Some((was, color)) if was == *given => color,
                _ => {
                    let color = if p.linear { given.map(linear_from_gamma) } else { *given };
                    let color = color.map(|c| c.powf(1.0 / self.times.max(1) as f32));
                    last = Some((*given, color));
                    color
                }
            };
            for i in [0, 1, 2, 0, 2, 3] {
                data.extend(clip(corners[i]));
                data.extend(color);
            }
        }
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_ne_bytes()).collect();
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("multiply"),
            contents: &bytes,
            usage: wgpu::BufferUsages::VERTEX,
        });
        let _ = self.vertices.set((buffer, (data.len() / VERTEX_LEN) as u32));
        Vec::new()
    }

    fn paint(&self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        let (Some(p), Some((buffer, count))) = (resources.get::<Pipeline>(), self.vertices.get()) else { return };
        // The vertices are placed on the whole window, not the clip.
        let [w, h] = info.screen_size_px;
        pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
        pass.set_pipeline(&p.pipeline);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(0..*count, 0..1);
    }
}

fn linear_from_gamma(v: f32) -> f32 {
    if v < 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

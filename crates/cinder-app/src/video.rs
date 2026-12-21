//! Video surfaces: the Home preview and the Editor viewer.
//!
//! Frames are drawn by a small wgpu pipeline instead of `image` handles:
//!
//! - **Persistent textures.** Each surface keeps its own textures and writes
//!   every new frame into them in place. No texture is created per frame,
//!   the previous picture stays on screen until the next one is fully
//!   uploaded (so there is never a blank or flickering frame), and a frame
//!   that is already uploaded is not uploaded again.
//! - **Colour conversion on the GPU.** Decoded video arrives as NV12 (the
//!   decoder's native layout, half the size of RGBA) and is converted with
//!   the right matrix (BT.709 or BT.601, limited or full range) in the
//!   shader, with bilinear filtering at display resolution. Screen captures
//!   arrive as BGRx and are drawn as is.
//! - **Freed when hidden.** A surface's textures are released at the end of
//!   the first frame in which it is not drawn, so a tab that isn't showing
//!   holds no GPU memory.

use cinder_engine::media::frame::{Layout, VideoFrame};
use iced::mouse;
use iced::widget::shader::{self, Viewport};
use iced::wgpu;
use iced::{Element, Length, Rectangle};
use std::collections::HashMap;
use std::sync::Arc;

/// Which on-screen surface a frame is for. Each keeps its own textures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    #[allow(dead_code)]
    HomePreview,
    EditorViewer,
    ClipViewer,
}

/// A video surface showing `frame`, letterboxed to fit.
pub fn surface<'a, Message: 'a>(which: Surface, frame: Arc<VideoFrame>) -> Element<'a, Message> {
    shader::Shader::new(Program { which, frame }).width(Length::Fill).height(Length::Fill).into()
}

struct Program {
    which: Surface,
    frame: Arc<VideoFrame>,
}

impl<Message> shader::Program<Message> for Program {
    type State = ();
    type Primitive = Primitive;

    fn draw(&self, _state: &(), _cursor: mouse::Cursor, _bounds: Rectangle) -> Primitive {
        Primitive { which: self.which, frame: self.frame.clone() }
    }
}

#[derive(Debug)]
pub struct Primitive {
    which: Surface,
    frame: Arc<VideoFrame>,
}

/// Scale of the picture inside the widget, in clip space, so it fits
/// without stretching (letterbox or pillarbox).
fn fit_scale(frame_w: u32, frame_h: u32, bounds: &Rectangle) -> [f32; 2] {
    let fa = frame_w.max(1) as f32 / frame_h.max(1) as f32;
    let ba = bounds.width.max(1.0) / bounds.height.max(1.0);
    if fa > ba { [1.0, ba / fa] } else { [fa / ba, 1.0] }
}

struct Slot {
    width: u32,
    height: u32,
    layout: Layout,
    planes: Vec<wgpu::Texture>,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    frame_id: u64,
    scale: [f32; 2],
    used: bool,
}

pub struct Pipeline {
    bgrx: wgpu::RenderPipeline,
    nv12: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Stand-in second plane for single-plane (BGRx) frames.
    blank: wgpu::TextureView,
    srgb_target: bool,
    slots: HashMap<Surface, Slot>,
}

const SHADER: &str = r#"
struct Params {
    scale: vec2<f32>,
    flags: u32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var plane0: texture_2d<f32>;
@group(0) @binding(2) var plane1: texture_2d<f32>;
@group(0) @binding(3) var smp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    // Triangle strip: (-1,-1) (1,-1) (-1,1) (1,1)
    let x = f32(i & 1u) * 2.0 - 1.0;
    let y = f32((i >> 1u) & 1u) * 2.0 - 1.0;
    var out: VsOut;
    out.pos = vec4<f32>(x * params.scale.x, y * params.scale.y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, 1.0 - (y + 1.0) * 0.5);
    return out;
}

const FULL_RANGE: u32 = 1u;
const BT709: u32 = 2u;
const SRGB_OUT: u32 = 4u;

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn finish(rgb: vec3<f32>) -> vec4<f32> {
    var c = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    // An sRGB render target encodes on write, so hand it linear light.
    if ((params.flags & SRGB_OUT) != 0u) {
        c = to_linear(c);
    }
    return vec4<f32>(c, 1.0);
}

// Shown smaller than its size (a 4K frame in a small viewer), one bilinear
// tap per pixel skips texels and shimmers. Average four taps spread over
// the pixel's footprint instead; when shown at size or larger the spread is
// zero and this is plain bilinear.
fn spread(uv: vec2<f32>, size: vec2<f32>) -> mat2x2<f32> {
    let dx = dpdx(uv);
    let dy = dpdy(uv);
    let texels = max(length(dx * size), length(dy * size));
    let k = clamp(texels - 1.0, 0.0, 1.0);
    return mat2x2<f32>(dx * k, dy * k);
}

fn sample4(t: texture_2d<f32>, uv: vec2<f32>, m: mat2x2<f32>) -> vec4<f32> {
    // A rotated grid: four taps, no two on a row or column.
    let a = m * vec2<f32>(0.125, 0.375);
    let b = m * vec2<f32>(-0.375, 0.125);
    return 0.25 * (textureSample(t, smp, uv + a) + textureSample(t, smp, uv - a) + textureSample(t, smp, uv + b) + textureSample(t, smp, uv - b));
}

@fragment
fn fs_bgrx(in: VsOut) -> @location(0) vec4<f32> {
    let m = spread(in.uv, vec2<f32>(textureDimensions(plane0)));
    return finish(sample4(plane0, in.uv, m).rgb);
}

@fragment
fn fs_nv12(in: VsOut) -> @location(0) vec4<f32> {
    let m = spread(in.uv, vec2<f32>(textureDimensions(plane0)));
    var y = sample4(plane0, in.uv, m).r;
    var uv = sample4(plane1, in.uv, m).rg - vec2<f32>(0.5);
    if ((params.flags & FULL_RANGE) == 0u) {
        y = (y - 16.0 / 255.0) * (255.0 / 219.0);
        uv = uv * (255.0 / 224.0);
    }
    var rgb: vec3<f32>;
    if ((params.flags & BT709) != 0u) {
        rgb = vec3<f32>(y + 1.5748 * uv.y, y - 0.1873 * uv.x - 0.4681 * uv.y, y + 1.8556 * uv.x);
    } else {
        rgb = vec3<f32>(y + 1.402 * uv.y, y - 0.344136 * uv.x - 0.714136 * uv.y, y + 1.772 * uv.x);
    }
    return finish(rgb);
}
"#;

impl shader::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("cinder video"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cinder video"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("cinder video"), bind_group_layouts: &[&layout], push_constant_ranges: &[] });
        let make = |fs: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("cinder video"),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("cinder video"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blank_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("cinder video blank"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &blank_tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &[128, 128],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(2), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        Self {
            bgrx: make("fs_bgrx"),
            nv12: make("fs_nv12"),
            layout,
            sampler,
            blank: blank_tex.create_view(&Default::default()),
            srgb_target: format.is_srgb(),
            slots: HashMap::new(),
        }
    }

    /// End of frame: release the textures of surfaces that were not drawn.
    fn trim(&mut self) {
        self.slots.retain(|_, s| std::mem::take(&mut s.used));
    }
}

/// Texture formats and sizes for each plane of a layout.
fn planes_of(layout: Layout, w: u32, h: u32) -> Vec<(wgpu::TextureFormat, u32, u32, u32)> {
    match layout {
        Layout::Bgrx => vec![(wgpu::TextureFormat::Bgra8Unorm, w, h, 4)],
        Layout::Nv12 { .. } => vec![(wgpu::TextureFormat::R8Unorm, w, h, 1), (wgpu::TextureFormat::Rg8Unorm, w.div_ceil(2), h.div_ceil(2), 2)],
    }
}

impl Pipeline {
    fn slot_for(&mut self, device: &wgpu::Device, which: Surface, f: &VideoFrame) -> &mut Slot {
        let fits = self.slots.get(&which).is_some_and(|s| s.width == f.width && s.height == f.height && s.layout == f.layout);
        if !fits {
            let planes: Vec<wgpu::Texture> = planes_of(f.layout, f.width, f.height)
                .into_iter()
                .map(|(format, w, h, _)| {
                    device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("cinder video plane"),
                        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    })
                })
                .collect();
            let views: Vec<wgpu::TextureView> = planes.iter().map(|t| t.create_view(&Default::default())).collect();
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("cinder video params"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let second = views.get(1).unwrap_or(&self.blank);
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("cinder video"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[0]) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(second) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            // Replacing the slot drops the old textures right away.
            self.slots.insert(which, Slot { width: f.width, height: f.height, layout: f.layout, planes, uniform, bind, frame_id: 0, scale: [0.0; 2], used: false });
        }
        self.slots.get_mut(&which).expect("inserted above")
    }
}

impl shader::Primitive for Primitive {
    type Pipeline = Pipeline;

    fn prepare(&self, pipeline: &mut Pipeline, device: &wgpu::Device, queue: &wgpu::Queue, bounds: &Rectangle, _viewport: &Viewport) {
        let f = &*self.frame;
        if f.width == 0 || f.height == 0 || f.planes.is_empty() {
            return;
        }
        let srgb = pipeline.srgb_target;
        let slot = pipeline.slot_for(device, self.which, f);
        slot.used = true;
        if slot.frame_id != f.id {
            for (i, (tex, (_, w, h, bpp))) in slot.planes.iter().zip(planes_of(f.layout, f.width, f.height)).enumerate() {
                let (Some(data), Some(&stride)) = (f.planes.get(i), f.strides.get(i)) else { continue };
                if stride < (w * bpp) as usize || data.len() < stride * (h as usize - 1) + (w * bpp) as usize {
                    continue; // malformed frame: keep the previous picture
                }
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    data,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride as u32), rows_per_image: Some(h) },
                    wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                );
            }
            slot.frame_id = f.id;
        }
        let scale = fit_scale(f.width, f.height, bounds);
        let flags: u32 = match f.layout {
            Layout::Bgrx => 0,
            Layout::Nv12 { full_range, bt709 } => u32::from(full_range) | (u32::from(bt709) << 1),
        } | if srgb { 4 } else { 0 };
        let mut bytes = [0u8; 16];
        bytes[0..4].copy_from_slice(&scale[0].to_le_bytes());
        bytes[4..8].copy_from_slice(&scale[1].to_le_bytes());
        bytes[8..12].copy_from_slice(&flags.to_le_bytes());
        if slot.scale != scale || slot.frame_id == f.id {
            queue.write_buffer(&slot.uniform, 0, &bytes);
            slot.scale = scale;
        }
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(slot) = pipeline.slots.get(&self.which) else { return true };
        pass.set_pipeline(match slot.layout {
            Layout::Bgrx => &pipeline.bgrx,
            Layout::Nv12 { .. } => &pipeline.nv12,
        });
        pass.set_bind_group(0, &slot.bind, &[]);
        pass.draw(0..4, 0..1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterboxes_without_stretching() {
        let b = Rectangle { x: 0.0, y: 0.0, width: 1600.0, height: 900.0 };
        assert_eq!(fit_scale(1920, 1080, &b), [1.0, 1.0]);
        let [sx, sy] = fit_scale(1080, 1920, &b);
        assert!(sy == 1.0 && (sx - (1080.0 / 1920.0) / (16.0 / 9.0)).abs() < 1e-5);
        let [sx, sy] = fit_scale(2560, 1080, &b);
        assert!(sx == 1.0 && sy < 1.0);
    }

    #[test]
    fn shader_compiles_and_validates() {
        let module = naga::front::wgsl::parse_str(SHADER).unwrap_or_else(|e| panic!("{}", e.emit_to_string(SHADER)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}"));
        for entry in ["vs", "fs_bgrx", "fs_nv12"] {
            assert!(module.entry_points.iter().any(|e| e.name == entry), "missing {entry}");
        }
    }

    fn copy(f: &VideoFrame) -> VideoFrame {
        VideoFrame { id: VideoFrame::next_id(), width: f.width, height: f.height, layout: f.layout, planes: f.planes.clone(), strides: f.strides.clone(), at: f.at }
    }

    /// Render frames through the real pipeline on whatever Vulkan/GL device
    /// is available (a software one is fine) and check the colours that come
    /// out. Skipped when the machine has no GPU API at all.
    #[test]
    fn renders_nv12_and_bgrx_with_correct_colours() {
        use cinder_engine::media::frame::FrameBuf;
        use iced::widget::shader::{Pipeline as _, Primitive as _};
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Ok(adapter) = rt.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { force_fallback_adapter: false, ..Default::default() })) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (device, queue) = rt.block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let (w, h) = (16u32, 16u32);

        // BT.709 limited range: pure red is Y=63, Cb=102, Cr=240.
        let nv12 = VideoFrame {
            id: 1,
            width: w,
            height: h,
            layout: Layout::Nv12 { full_range: false, bt709: true },
            planes: vec![FrameBuf::owned(vec![63; (w * h) as usize]), FrameBuf::owned([102u8, 240].repeat((w * h / 4) as usize))],
            strides: vec![w as usize, w as usize],
            at: 0.0,
        };
        let bgrx = VideoFrame {
            id: 2,
            width: w,
            height: h,
            layout: Layout::Bgrx,
            planes: vec![FrameBuf::owned([10u8, 200, 50, 0].repeat((w * h) as usize))],
            strides: vec![(w * 4) as usize],
            at: 0.0,
        };
        for format in [wgpu::TextureFormat::Rgba8UnormSrgb, wgpu::TextureFormat::Rgba8Unorm] {
            let mut pipeline = Pipeline::new(&device, &queue, format);
            for (frame, want) in [(copy(&nv12), [255u8, 0, 0]), (copy(&bgrx), [50, 200, 10])] {
                let prim = Primitive { which: Surface::EditorViewer, frame: Arc::new(frame) };
                let bounds = Rectangle { x: 0.0, y: 0.0, width: w as f32, height: h as f32 };
                prim.prepare(&mut pipeline, &device, &queue, &bounds, &Viewport::with_physical_size(iced::Size::new(w, h), 1.0));
                let target = device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let view = target.create_view(&Default::default());
                let mut enc = device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                        })],
                        ..Default::default()
                    });
                    assert!(prim.draw(&pipeline, &mut pass));
                }
                let row = 256u32; // copy rows must be 256-byte aligned
                let buf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
                    wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                );
                queue.submit([enc.finish()]);
                buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                let data = buf.slice(..).get_mapped_range();
                let px = &data[(8 * row + 8 * 4) as usize..(8 * row + 8 * 4 + 3) as usize];
                assert!(px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3), "{format:?}: got {px:?}, want {want:?}");
                drop(data);
                buf.unmap();
                // The end of a frame keeps a surface that was drawn and frees
                // it after a frame in which it wasn't.
                pipeline.trim();
                assert!(pipeline.slots.contains_key(&Surface::EditorViewer));
                pipeline.trim();
                assert!(pipeline.slots.is_empty(), "textures of a hidden surface are freed");
            }
        }
    }

    /// A frame shown five times smaller than its size: fine detail is
    /// averaged, not picked one texel at a time (which shimmers).
    #[test]
    fn shrunk_frames_are_averaged_not_aliased() {
        use cinder_engine::media::frame::FrameBuf;
        use iced::widget::shader::{Pipeline as _, Primitive as _};
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Ok(adapter) = rt.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (device, queue) = rt.block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        // One-texel black and white stripes, 80 wide, drawn 16 wide: a single
        // bilinear tap per pixel lands on one stripe and reads 0 or 255.
        let (sw, sh, w, h) = (80u32, 16u32, 16u32, 16u32);
        let mut px = Vec::with_capacity((sw * sh * 4) as usize);
        for _ in 0..sh {
            for x in 0..sw {
                let v = if x % 2 == 0 { 255 } else { 0 };
                px.extend_from_slice(&[v, v, v, 0]);
            }
        }
        let frame = VideoFrame { id: 9, width: sw, height: sh, layout: Layout::Bgrx, planes: vec![FrameBuf::owned(px)], strides: vec![(sw * 4) as usize], at: 0.0 };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut pipeline = Pipeline::new(&device, &queue, format);
        let prim = Primitive { which: Surface::EditorViewer, frame: Arc::new(frame) };
        let bounds = Rectangle { x: 0.0, y: 0.0, width: w as f32, height: h as f32 };
        prim.prepare(&mut pipeline, &device, &queue, &bounds, &Viewport::with_physical_size(iced::Size::new(w, h), 1.0));
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            assert!(prim.draw(&pipeline, &mut pass));
        }
        let row = 256u32;
        let buf = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = buf.slice(..).get_mapped_range();
        let line: Vec<u8> = (0..w).map(|x| data[(8 * row + x * 4) as usize]).collect();
        // The ends touch the frame's edge, where clamping skews the average.
        assert!(line[1..w as usize - 1].iter().all(|v| (64..=192).contains(v)), "stripes alias: {line:?}");
    }

    #[test]
    fn plane_sizes_round_up_for_odd_frames() {
        let p = planes_of(Layout::Nv12 { full_range: false, bt709: true }, 1279, 719);
        assert_eq!((p[1].1, p[1].2), (640, 360));
        assert_eq!(planes_of(Layout::Bgrx, 10, 10).len(), 1);
    }
}

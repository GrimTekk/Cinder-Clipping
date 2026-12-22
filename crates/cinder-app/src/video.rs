//! Video surfaces: the Home preview and the Editor viewer.
//!
//! Frames are drawn by a small wgpu pipeline instead of `image` handles:
//!
//! - **Persistent textures.** Each surface keeps its own textures and writes
//!   every new frame into them in place. No texture is created per frame,
//!   the previous picture stays on screen until the next one is fully
//!   uploaded (so there is never a blank or flickering frame), and a frame
//!   that is already uploaded is not uploaded again.
//! - **Colour conversion on the GPU.** Decoded video arrives as NV12 or
//!   P010 (the decoder's native layouts, 8 or 10 bits, half the size of RGBA)
//!   and is converted in the shader with the file's own range, matrix
//!   (BT.601, BT.709, BT.2020) and chroma position. BT.2020 colour is mapped
//!   into the screen's gamut and HDR (PQ, HLG) is tone-mapped with the same
//!   curve as saved files. Screen captures arrive as BGRx and are drawn as is.
//! - **Scaled like a video player.** Shrunk pictures are averaged over each
//!   pixel's whole footprint (no shimmering HUD text); enlarged ones use
//!   Catmull-Rom, which stays sharper than bilinear.
//! - **Freed when hidden.** A surface's textures are released at the end of
//!   the first frame in which it is not drawn, so a tab that isn't showing
//!   holds no GPU memory.

use cinder_core::timeline::TransitionKind;
use cinder_engine::media::frame::{Layout, Matrix, Transfer, VideoFrame, Yuv};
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
    /// The incoming clip's picture during a transition in the Editor.
    EditorIncoming,
    ClipViewer,
    /// A clip playing under the pointer: one for each, as one leaves while
    /// the next comes in.
    Hover(u64),
}

/// How a picture sits in its widget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// Of its corners.
    pub radius: f32,
    pub alpha: f32,
    /// Fill the widget and crop what is over, rather than fit in it.
    pub cover: bool,
    /// Round the widget's corners, not the picture's: they are the frame of
    /// an exported picture, which this one may not fill.
    pub boxed: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self { radius: 0.0, alpha: 1.0, cover: false, boxed: false }
    }
}

/// A video surface showing `frame`.
pub fn surface<'a, Message: 'a>(which: Surface, frame: Arc<VideoFrame>, look: Look) -> Element<'a, Message> {
    shader::Shader::new(Program { which, frame, look }).width(Length::Fill).height(Length::Fill).into()
}

struct Program {
    which: Surface,
    frame: Arc<VideoFrame>,
    look: Look,
}

impl<Message> shader::Program<Message> for Program {
    type State = ();
    type Primitive = Primitive;

    fn draw(&self, _state: &(), _cursor: mouse::Cursor, _bounds: Rectangle) -> Primitive {
        Primitive::new(self.which, Some(self.frame.clone()), self.look)
    }
}

#[derive(Debug)]
pub struct Primitive {
    which: Surface,
    /// None while the first one is on its way.
    frame: Option<Arc<VideoFrame>>,
    look: Look,
}

impl Primitive {
    pub fn new(which: Surface, frame: Option<Arc<VideoFrame>>, look: Look) -> Self {
        Self { which, frame, look }
    }
}

/// Where a picture goes, in the shader's terms.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    scale: [f32; 2],
    /// Half the widget, and half the rectangle with the round corners, in
    /// pixels of the screen.
    half: [f32; 2],
    shape: [f32; 2],
    radius: f32,
    alpha: f32,
}

impl Place {
    fn of(f: &VideoFrame, look: Look, bounds: &Rectangle, density: f32) -> Self {
        let mut scale = fit_scale(f.width, f.height, bounds);
        if look.cover {
            let k = 1.0 / scale[0].min(scale[1]).max(1e-3);
            scale = [scale[0] * k, scale[1] * k];
        }
        let half = [bounds.width * density / 2.0, bounds.height * density / 2.0];
        let shape = if look.boxed { half } else { [half[0] * scale[0].min(1.0), half[1] * scale[1].min(1.0)] };
        Self { scale, half, shape, radius: (look.radius * density).min(shape[0]).min(shape[1]), alpha: look.alpha }
    }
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
    used: bool,
}

pub struct Pipeline {
    bgrx: wgpu::RenderPipeline,
    yuv: wgpu::RenderPipeline,
    mix: wgpu::RenderPipeline,
    mix_params: wgpu::Buffer,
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
    // Where chroma samples really sit, in chroma texture coordinates.
    chroma_shift: vec2<f32>,
    // Luma black and gain, chroma centre and gain, in the texture's units.
    range: vec4<f32>,
    // R from V, G from U, G from V, B from U.
    coef: vec4<f32>,
    flags: u32,
    // Tone-mapping shoulder: the peak in shoulder units, squared.
    white2: f32,
    _pad0: u32,
    _pad1: u32,
    // Half the widget, half the rounded rectangle, in pixels.
    half_shape: vec4<f32>,
    // Corner radius in pixels, and how solid it is.
    look: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var plane0: texture_2d<f32>;
@group(0) @binding(2) var plane1: texture_2d<f32>;
@group(0) @binding(3) var smp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // From the widget's middle, in pixels.
    @location(1) at: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    // Triangle strip: (-1,-1) (1,-1) (-1,1) (1,1)
    let x = f32(i & 1u) * 2.0 - 1.0;
    let y = f32((i >> 1u) & 1u) * 2.0 - 1.0;
    var out: VsOut;
    out.pos = vec4<f32>(x * params.scale.x, y * params.scale.y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, 1.0 - (y + 1.0) * 0.5);
    out.at = out.pos.xy * params.half_shape.xy;
    return out;
}

const SRGB_OUT: u32 = 4u;
// Planes hold 16-bit samples split over two 8-bit channels (P010).
const PACKED16: u32 = 8u;
const PQ: u32 = 16u;
const HLG: u32 = 32u;
const WIDE_GAMUT: u32 = 64u;

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn to_srgb(l: vec3<f32>) -> vec3<f32> {
    let lo = l * 12.92;
    let hi = 1.055 * pow(l, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, l <= vec3<f32>(0.0031308));
}

// How much of this pixel is the picture: all, but at the round corners.
fn cover(at: vec2<f32>) -> f32 {
    let r = params.look.x;
    if (r <= 0.0) {
        return params.look.y;
    }
    let q = abs(at) - params.half_shape.zw + r;
    let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    return clamp(0.5 - d, 0.0, 1.0) * params.look.y;
}

fn finish(rgb: vec3<f32>, at: vec2<f32>) -> vec4<f32> {
    var c = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    // An sRGB render target encodes on write, so hand it linear light.
    if ((params.flags & SRGB_OUT) != 0u) {
        c = to_linear(c);
    }
    let a = cover(at);
    return vec4<f32>(c * a, a);
}

// ---- scaling --------------------------------------------------------------

fn tap(t: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(t, smp, uv, 0.0);
}

// Catmull-Rom from nine bilinear taps: sharper than bilinear when the
// picture is enlarged, and exact at 1:1.
fn catmull_rom(t: texture_2d<f32>, uv: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let p = uv * size;
    let c = floor(p - 0.5) + 0.5;
    let f = p - c;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (c - 1.0) / size;
    let t3 = (c + 2.0) / size;
    let t12 = (c + w2 / w12) / size;
    var r = (tap(t, vec2<f32>(t0.x, t0.y)) * w0.x + tap(t, vec2<f32>(t12.x, t0.y)) * w12.x + tap(t, vec2<f32>(t3.x, t0.y)) * w3.x) * w0.y;
    r += (tap(t, vec2<f32>(t0.x, t12.y)) * w0.x + tap(t, vec2<f32>(t12.x, t12.y)) * w12.x + tap(t, vec2<f32>(t3.x, t12.y)) * w3.x) * w12.y;
    r += (tap(t, vec2<f32>(t0.x, t3.y)) * w0.x + tap(t, vec2<f32>(t12.x, t3.y)) * w12.x + tap(t, vec2<f32>(t3.x, t3.y)) * w3.x) * w3.y;
    return r;
}

// Lanczos-2's weight at `x` (in output pixels from the centre).
fn cr(x: f32) -> f32 {
    let a = abs(x);
    if (a < 1e-4) {
        return 1.0;
    }
    if (a >= 2.0) {
        return 0.0;
    }
    let p = 3.14159265 * a;
    return 2.0 * sin(p) * sin(p * 0.5) / (p * p);
}

// Two neighbouring texels in one bilinear fetch: how far from the first to
// read, and their weight together. Where the kernel changes sign between
// them no point does for both, and the heavier one stands for the pair.
fn pair(a: f32, b: f32) -> vec2<f32> {
    if (a * b < 0.0) {
        return vec2<f32>(select(0.0, 1.0, abs(b) > abs(a)), a + b);
    }
    return vec2<f32>(b / select(a + b, 1.0, a + b == 0.0), a + b);
}

// Shrunk: Catmull-Rom stretched to the output's pixel size, like a video
// player's downscaler. Every texel under the kernel is reached (taps at most
// about a texel apart, each a bilinear average), so fine detail like HUD
// text neither shimmers nor goes soft. The tap count is capped for small
// GPUs; past that the taps spread a little further apart.
fn shrink(t: texture_2d<f32>, uv: vec2<f32>, size: vec2<f32>, foot: vec2<f32>) -> vec4<f32> {
    let radius = 2.0 * foot;
    // Mild shrinking: weigh the texels themselves. Bilinear taps would add
    // a texel's worth of blur, which is a lot next to a small footprint.
    if (max(radius.x, radius.y) <= 5.0) {
        let p = uv * size - 0.5;
        let lo = vec2<i32>(floor(p - radius)) + 1;
        let hi = vec2<i32>(floor(p + radius));
        var sum = vec4<f32>(0.0);
        var total = 0.0;
        for (var y = lo.y; y <= hi.y; y += 2) {
            let v = (f32(y) - p.y) / foot.y;
            let py = pair(cr(v), cr(v + 1.0 / foot.y));
            for (var x = lo.x; x <= hi.x; x += 2) {
                let u = (f32(x) - p.x) / foot.x;
                let px = pair(cr(u), cr(u + 1.0 / foot.x));
                let w = px.y * py.y;
                sum += tap(t, (vec2<f32>(f32(x) + px.x, f32(y) + py.x) + 0.5) / size) * w;
                total += w;
            }
        }
        return sum / total;
    }
    let n = clamp(vec2<i32>(ceil(2.0 * radius)), vec2<i32>(4), vec2<i32>(8));
    let step = 2.0 * radius / vec2<f32>(n);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var j = 0; j < n.y; j++) {
        let oy = -radius.y + step.y * (f32(j) + 0.5);
        let wy = cr(oy / foot.y);
        for (var i = 0; i < n.x; i++) {
            let ox = -radius.x + step.x * (f32(i) + 0.5);
            let w = cr(ox / foot.x) * wy;
            sum += tap(t, uv + vec2<f32>(ox, oy) / size) * w;
            total += w;
        }
    }
    return sum / total;
}

// One plane, filtered for the size it is drawn at. `d` is the screen-space
// change of uv along x (xy) and y (zw).
fn plane(t: texture_2d<f32>, uv: vec2<f32>, d: vec4<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(t));
    let foot = max(abs(d.xy), abs(d.zw)) * size;
    if (max(foot.x, foot.y) > 1.01) {
        return shrink(t, uv, size, max(foot, vec2<f32>(1.0)));
    }
    return catmull_rom(t, uv, size);
}

// ---- colour -----------------------------------------------------------------

fn pq_to_nits(e: vec3<f32>) -> vec3<f32> {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 4096.0 * 128.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 4096.0 * 32.0;
    let c3 = 2392.0 / 4096.0 * 32.0;
    let p = pow(clamp(e, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / m2));
    return 10000.0 * pow(max(p - c1, vec3<f32>(0.0)) / (c2 - c3 * p), vec3<f32>(1.0 / m1));
}

fn hlg_to_nits(e: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    let x = clamp(e, vec3<f32>(0.0), vec3<f32>(1.0));
    let scene = select(exp((x - c) / a) + b, x * x / 3.0, x <= vec3<f32>(0.5)) / 12.0;
    // The reference 1000-nit display: system gamma 1.2 on scene luminance.
    let ys = max(dot(scene, vec3<f32>(0.2627, 0.6780, 0.0593)), 1e-6);
    return 1000.0 * pow(ys, 0.2) * scene;
}

fn bt2020_to_709(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(c, vec3<f32>(1.6605, -0.5876, -0.0728)),
        dot(c, vec3<f32>(-0.1246, 1.1329, -0.0083)),
        dot(c, vec3<f32>(-0.0182, -0.1006, 1.1187)),
    );
}

// Light relative to SDR white (1.0 = 203 nits) to SDR: below 80 % it passes
// unchanged, above it an extended Reinhard shoulder on the largest channel
// takes the peak to white, keeping hues. The same curve as media::color.
fn tone_map(l: vec3<f32>, white2: f32) -> vec3<f32> {
    let knee = 0.8;
    let c = max(l, vec3<f32>(0.0));
    let m = max(c.r, max(c.g, c.b));
    if (m <= knee) {
        return c;
    }
    let x = (m - knee) / (1.0 - knee);
    let s = knee + (1.0 - knee) * min(x * (1.0 + x / white2) / (1.0 + x), 1.0);
    return c * (s / m);
}

fn yuv_to_rgb(k: vec4<f32>, y: f32, u: f32, v: f32) -> vec3<f32> {
    return vec3<f32>(y + k.x * v, y - k.y * u - k.z * v, y + k.w * u);
}

// Video RGB to the screen's (gamma-encoded BT.709 / sRGB).
fn to_screen(k: Params, rgb: vec3<f32>) -> vec3<f32> {
    let flags = k.flags;
    if ((flags & (PQ | HLG)) != 0u) {
        var nits: vec3<f32>;
        if ((flags & PQ) != 0u) {
            nits = pq_to_nits(rgb);
        } else {
            nits = hlg_to_nits(rgb);
        }
        var l = nits / 203.0;
        if ((flags & WIDE_GAMUT) != 0u) {
            l = bt2020_to_709(l);
        }
        return to_srgb(clamp(tone_map(l, k.white2), vec3<f32>(0.0), vec3<f32>(1.0)));
    }
    if ((flags & WIDE_GAMUT) != 0u) {
        // BT.2020 SDR: into light, into the smaller gamut, and back.
        let l = bt2020_to_709(pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.4)));
        return pow(clamp(l, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.4));
    }
    return rgb;
}

@fragment
fn fs_bgrx(in: VsOut) -> @location(0) vec4<f32> {
    let d = vec4<f32>(dpdx(in.uv), dpdy(in.uv));
    return finish(plane(plane0, in.uv, d).rgb, in.at);
}

// The screen colour of a decoded picture described by `k`.
fn decoded(k: Params, luma: texture_2d<f32>, chroma: texture_2d<f32>, uv: vec2<f32>, d: vec4<f32>) -> vec3<f32> {
    let ys = plane(luma, uv, d);
    let cs = plane(chroma, uv + k.chroma_shift, d);
    var y: f32;
    var u: f32;
    var v: f32;
    if ((k.flags & PACKED16) != 0u) {
        // Low byte, high byte: (lo * 255 + hi * 255 * 256) / 65535.
        let w = vec2<f32>(255.0, 65280.0) / 65535.0;
        y = dot(ys.rg, w);
        u = dot(cs.rg, w);
        v = dot(cs.ba, w);
    } else {
        y = ys.r;
        u = cs.r;
        v = cs.g;
    }
    let r = k.range;
    return to_screen(k, yuv_to_rgb(k.coef, (y - r.x) * r.y, (u - r.z) * r.w, (v - r.z) * r.w));
}

@fragment
fn fs_yuv(in: VsOut) -> @location(0) vec4<f32> {
    let d = vec4<f32>(dpdx(in.uv), dpdy(in.uv));
    return finish(decoded(params, plane0, plane1, in.uv, d), in.at);
}

// ---- transitions between two pictures ----------------------------------------
// The same sums as FFmpeg's `xfade`, which exports use.

struct Mix {
    kind: u32,
    // 0 is all of the first picture, 1 all of the second.
    progress: f32,
    // The exported picture's size: FFmpeg moves pictures by whole pixels.
    size: vec2<f32>,
    // How much of the frame each picture fills.
    fit_a: vec2<f32>,
    fit_b: vec2<f32>,
};

@group(1) @binding(0) var<uniform> params_b: Params;
@group(1) @binding(1) var plane0_b: texture_2d<f32>;
@group(1) @binding(2) var plane1_b: texture_2d<f32>;
// (In the first group: Iced's windows allow two.)
@group(0) @binding(4) var<uniform> mixing: Mix;

fn inside(p: vec2<f32>) -> bool {
    return all(p >= vec2<f32>(0.0)) && all(p <= vec2<f32>(1.0));
}

fn first_at(uv: vec2<f32>, d: vec4<f32>) -> vec3<f32> {
    let p = (uv - 0.5) / mixing.fit_a + 0.5;
    if (!inside(p)) {
        return vec3<f32>(0.0);
    }
    return decoded(params, plane0, plane1, p, d / mixing.fit_a.xyxy);
}

fn second_at(uv: vec2<f32>, d: vec4<f32>) -> vec3<f32> {
    let p = (uv - 0.5) / mixing.fit_b + 0.5;
    if (!inside(p)) {
        return vec3<f32>(0.0);
    }
    return decoded(params_b, plane0_b, plane1_b, p, d / mixing.fit_b.xyxy);
}

@fragment
fn fs_mix(in: VsOut) -> @location(0) vec4<f32> {
    let d = vec4<f32>(dpdx(in.uv), dpdy(in.uv));
    let uv = in.uv;
    // What is left of the first picture.
    let left = 1.0 - mixing.progress;
    switch mixing.kind {
        case 1u: {
            // To black and back. FFmpeg's black is luma 0, a little under
            // video black (16 of 16 to 235), so it is here too.
            let black = vec3<f32>(-16.0 / 219.0);
            let a = mix(black, first_at(uv, d), smoothstep(0.8, 1.0, left));
            let b = mix(second_at(uv, d), black, smoothstep(0.2, 1.0, left));
            return finish(mix(b, a, left), in.at);
        }
        case 2u: {
            // The second pushes the first out to the left.
            let x = uv.x - floor(left * mixing.size.x) / mixing.size.x;
            if (x >= 0.0) {
                return finish(second_at(vec2<f32>(x, uv.y), d), in.at);
            }
            return finish(first_at(vec2<f32>(x + 1.0, uv.y), d), in.at);
        }
        case 3u: {
            if (uv.x > (floor(left * mixing.size.x) + 1.0) / mixing.size.x) {
                return finish(second_at(uv, d), in.at);
            }
            return finish(first_at(uv, d), in.at);
        }
        case 4u: {
            let zoom = smoothstep(0.5, 1.0, left);
            // One pixel fills the picture at the closest: the same one.
            let at = (ceil(((uv - 0.5) * zoom + 0.5) * (mixing.size - 1.0)) + 0.5) / mixing.size;
            let a = first_at(at, d * zoom);
            return finish(mix(second_at(uv, d), a, smoothstep(0.0, 0.5, left)), in.at);
        }
        default: {
            return finish(mix(second_at(uv, d), first_at(uv, d), left), in.at);
        }
    }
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
                // The transition being drawn, if any.
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let mix_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cinder transition"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let laid_out = |groups: &[&wgpu::BindGroupLayout]| device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("cinder video"), bind_group_layouts: groups, push_constant_ranges: &[] });
        let pl = laid_out(&[&layout]);
        let pl_mix = laid_out(&[&layout, &layout]);
        let make = |fs: &str, pl: &wgpu::PipelineLayout| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("cinder video"),
                layout: Some(pl),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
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
            bgrx: make("fs_bgrx", &pl),
            yuv: make("fs_yuv", &pl),
            mix: make("fs_mix", &pl_mix),
            mix_params,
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

/// Texture formats and sizes for each plane of a layout. P010's 16-bit
/// samples go in as byte pairs (low, high) in 8-bit channels: filtering is
/// linear, so filtering the two bytes apart and joining them in the shader
/// is exact, and 8-bit formats need no optional GPU feature.
fn planes_of(layout: Layout, w: u32, h: u32) -> Vec<(wgpu::TextureFormat, u32, u32, u32)> {
    use wgpu::TextureFormat as F;
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    match layout {
        Layout::Bgrx => vec![(F::Bgra8Unorm, w, h, 4)],
        Layout::Nv12(_) => vec![(F::R8Unorm, w, h, 1), (F::Rg8Unorm, cw, ch, 2)],
        Layout::P010(_) => vec![(F::Rg8Unorm, w, h, 2), (F::Rgba8Unorm, cw, ch, 4)],
    }
}

const SRGB_OUT: u32 = 4;
const PACKED16: u32 = 8;
const PQ: u32 = 16;
const HLG: u32 = 32;
const WIDE_GAMUT: u32 = 64;

/// HDR highlights are rolled off towards this brightness, as in the live
/// preview (files rarely say what they were mastered for).
const HDR_PEAK_NITS: f32 = cinder_engine::media::color::PREVIEW_PEAK_NITS;

/// Bytes of the shader's parameters.
const PARAMS: usize = 96;

/// The shader's parameters for one frame drawn at `place`.
fn params(f: &VideoFrame, place: Place, srgb: bool) -> [u8; PARAMS] {
    let mut flags = if srgb { SRGB_OUT } else { 0 };
    let (mut shift, mut range, mut coef) = ([0.0f32; 2], [0.0f32, 1.0, 0.0, 1.0], [0.0f32; 4]);
    if let Layout::Nv12(c) | Layout::P010(c) = f.layout {
        let deep = matches!(f.layout, Layout::P010(_));
        if deep {
            flags |= PACKED16;
        }
        flags |= match c.transfer {
            Transfer::Sdr => 0,
            Transfer::Pq => PQ,
            Transfer::Hlg => HLG,
        };
        if c.wide_gamut {
            flags |= WIDE_GAMUT;
        }
        range = yuv_range(c, deep);
        coef = yuv_coefficients(c.matrix);
        if c.chroma_left {
            // The chroma sample sits on the left luma sample of its pair, a
            // quarter of a chroma texel left of where the texture puts it.
            shift[0] = 0.25 / f.width.div_ceil(2).max(1) as f32;
        }
    }
    let sdr = cinder_engine::media::color::SDR_WHITE_NITS;
    let white = (HDR_PEAK_NITS.max(sdr) / sdr - 0.8) / 0.2;
    let mut b = [0u8; PARAMS];
    let mut put = |i: usize, v: [u8; 4]| b[i * 4..i * 4 + 4].copy_from_slice(&v);
    for (i, v) in [place.scale[0], place.scale[1], shift[0], shift[1]].into_iter().chain(range).chain(coef).enumerate() {
        put(i, v.to_le_bytes());
    }
    put(12, flags.to_le_bytes());
    put(13, (white * white).to_le_bytes());
    for (i, v) in place.half.into_iter().chain(place.shape).chain([place.radius, place.alpha]).enumerate() {
        put(16 + i, v.to_le_bytes());
    }
    b
}

/// Luma black and gain, chroma centre and gain, in the units the shader
/// reads samples in (8-bit: n / 255; P010: n * 64 / 65535).
fn yuv_range(c: Yuv, deep: bool) -> [f32; 4] {
    if deep {
        let u = |code: f32| code * 64.0 / 65535.0;
        if c.full_range { [0.0, 1.0 / u(1023.0), u(512.0), 1.0 / u(1023.0)] } else { [u(64.0), 1.0 / u(876.0), u(512.0), 1.0 / u(896.0)] }
    } else {
        let u = |code: f32| code / 255.0;
        if c.full_range { [0.0, 1.0, u(128.0), 1.0] } else { [u(16.0), 1.0 / u(219.0), u(128.0), 1.0 / u(224.0)] }
    }
}

/// R from V, G from U, G from V, B from U for a matrix's Kr and Kb.
fn yuv_coefficients(m: Matrix) -> [f32; 4] {
    let (kr, kb) = match m {
        Matrix::Bt601 => (0.299f32, 0.114f32),
        Matrix::Bt709 => (0.2126, 0.0722),
        Matrix::Bt2020 => (0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    [2.0 * (1.0 - kr), 2.0 * kb * (1.0 - kb) / kg, 2.0 * kr * (1.0 - kr) / kg, 2.0 * (1.0 - kb)]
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
                size: PARAMS as u64,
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
                    wgpu::BindGroupEntry { binding: 4, resource: self.mix_params.as_entire_binding() },
                ],
            });
            // Replacing the slot drops the old textures right away.
            self.slots.insert(which, Slot { width: f.width, height: f.height, layout: f.layout, planes, uniform, bind, frame_id: 0, used: false });
        }
        self.slots.get_mut(&which).expect("inserted above")
    }
}

impl Pipeline {
    /// Put a picture in its surface's textures, unless it is there already.
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, which: Surface, f: &VideoFrame, place: Place) {
        if f.width == 0 || f.height == 0 || f.planes.is_empty() {
            return;
        }
        let srgb = self.srgb_target;
        let slot = self.slot_for(device, which, f);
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
        queue.write_buffer(&slot.uniform, 0, &params(f, place, srgb));
    }
}

impl shader::Primitive for Primitive {
    type Pipeline = Pipeline;

    fn prepare(&self, pipeline: &mut Pipeline, device: &wgpu::Device, queue: &wgpu::Queue, bounds: &Rectangle, viewport: &Viewport) {
        let Some(f) = self.frame.as_deref() else { return };
        if f.width == 0 || f.height == 0 {
            return;
        }
        let place = Place::of(f, self.look, bounds, viewport.scale_factor());
        let Some(m) = &f.mix else {
            pipeline.upload(device, queue, self.which, f, place);
            return;
        };
        // The exported picture's shape, with both clips fitted into it.
        let shape = Rectangle { width: f.width as f32, height: f.height as f32, ..Rectangle::default() };
        pipeline.upload(device, queue, self.which, &m.from, place);
        pipeline.upload(device, queue, Surface::EditorIncoming, &m.to, place);
        let mut b = [0u8; 32];
        let kind: u32 = match m.kind {
            TransitionKind::Crossfade => 0,
            TransitionKind::Black => 1,
            TransitionKind::Slide => 2,
            TransitionKind::Wipe => 3,
            TransitionKind::Zoom => 4,
        };
        b[0..4].copy_from_slice(&kind.to_le_bytes());
        b[4..8].copy_from_slice(&m.progress.to_le_bytes());
        b[8..12].copy_from_slice(&(f.width as f32).to_le_bytes());
        b[12..16].copy_from_slice(&(f.height as f32).to_le_bytes());
        for (i, v) in fit_scale(m.from.width, m.from.height, &shape).into_iter().chain(fit_scale(m.to.width, m.to.height, &shape)).enumerate() {
            b[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        queue.write_buffer(&pipeline.mix_params, 0, &b);
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(slot) = pipeline.slots.get(&self.which) else { return true };
        let Some(frame) = &self.frame else { return true };
        if frame.mix.is_some() {
            let Some(to) = pipeline.slots.get(&Surface::EditorIncoming) else { return true };
            pass.set_pipeline(&pipeline.mix);
            pass.set_bind_group(1, &to.bind, &[]);
        } else {
            pass.set_pipeline(match slot.layout {
                Layout::Bgrx => &pipeline.bgrx,
                Layout::Nv12(_) | Layout::P010(_) => &pipeline.yuv,
            });
        }
        pass.set_bind_group(0, &slot.bind, &[]);
        pass.draw(0..4, 0..1);
        true
    }
}

/// A GPU device with the limits Iced asks for its windows (its compositor):
/// tests on a roomier one would pass with a shader the app can't load.
#[cfg(test)]
pub(crate) fn window_device() -> wgpu::DeviceDescriptor<'static> {
    wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits { max_bind_groups: 2, max_non_sampler_bindings: 2048, ..wgpu::Limits::default() },
        ..Default::default()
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
    fn rounds_the_picture_or_its_frame() {
        let f = VideoFrame { id: 1, width: 2000, height: 1000, layout: Layout::Bgrx, planes: vec![], strides: vec![], at: 0.0, mix: None };
        let b = Rectangle { x: 0.0, y: 0.0, width: 100.0, height: 100.0 };
        let look = Look { radius: 10.0, ..Look::default() };
        // Fitted: 100 by 50, on a screen of double density.
        let p = Place::of(&f, look, &b, 2.0);
        assert_eq!((p.scale, p.shape, p.radius), ([1.0, 0.5], [100.0, 50.0], 20.0));
        assert_eq!(Place::of(&f, Look { boxed: true, ..look }, &b, 2.0).shape, [100.0, 100.0]);
        // Filling it, the sides are cut off and the corners are the widget's.
        let p = Place::of(&f, Look { cover: true, ..look }, &b, 1.0);
        assert_eq!((p.scale, p.shape), ([2.0, 1.0], [50.0, 50.0]));
    }

    #[test]
    fn shader_compiles_and_validates() {
        let module = naga::front::wgsl::parse_str(SHADER).unwrap_or_else(|e| panic!("{}", e.emit_to_string(SHADER)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}"));
        for entry in ["vs", "fs_bgrx", "fs_yuv", "fs_mix"] {
            assert!(module.entry_points.iter().any(|e| e.name == entry), "missing {entry}");
        }
    }

    fn copy(f: &VideoFrame) -> VideoFrame {
        VideoFrame { id: VideoFrame::next_id(), width: f.width, height: f.height, layout: f.layout, planes: f.planes.clone(), strides: f.strides.clone(), at: f.at, mix: None }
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
        let (device, queue) = rt.block_on(adapter.request_device(&window_device())).unwrap();
        let (w, h) = (16u32, 16u32);

        // BT.709 limited range: pure red is Y=63, Cb=102, Cr=240.
        let nv12 = VideoFrame {
            id: 1,
            width: w,
            height: h,
            layout: Layout::Nv12(Yuv::HD),
            planes: vec![FrameBuf::owned(vec![63; (w * h) as usize]), FrameBuf::owned([102u8, 240].repeat((w * h / 4) as usize))],
            strides: vec![w as usize, w as usize],
            at: 0.0,
            mix: None,
        };
        let bgrx = VideoFrame {
            id: 2,
            width: w,
            height: h,
            layout: Layout::Bgrx,
            planes: vec![FrameBuf::owned([10u8, 200, 50, 0].repeat((w * h) as usize))],
            strides: vec![(w * 4) as usize],
            at: 0.0,
            mix: None,
        };
        // 10-bit (P010: 16-bit words, value in the top bits) from 10-bit codes.
        let p010 = |id: u64, yuv: Yuv, y: u16, u: u16, v: u16| {
            let word = |c: u16| (c << 6).to_le_bytes();
            let (yw, uw, vw) = (word(y), word(u), word(v));
            VideoFrame {
                id,
                width: w,
                height: h,
                layout: Layout::P010(yuv),
                planes: vec![FrameBuf::owned(yw.repeat((w * h) as usize)), FrameBuf::owned([uw, vw].concat().repeat((w * h / 4) as usize))],
                strides: vec![(w * 2) as usize, (w * 2) as usize],
                at: 0.0,
            mix: None,
            }
        };
        // The same red in 10 bits: every code times four.
        let red10 = p010(3, Yuv::HD, 63 * 4, 102 * 4, 240 * 4);
        // Full-range BT.601 (JPEG-style): Y=124, Cb=86, Cr=182 is (200, 100, 50).
        let full601 = VideoFrame {
            id: 4,
            layout: Layout::Nv12(Yuv { full_range: true, matrix: Matrix::Bt601, chroma_left: false, ..Yuv::HD }),
            planes: vec![FrameBuf::owned(vec![124; (w * h) as usize]), FrameBuf::owned([86u8, 182].repeat((w * h / 4) as usize))],
            ..copy(&nv12)
        };
        // HDR10 grey at SDR reference white (203 nits) comes out as the tone
        // curve puts it: just under white, as in saved SDR files.
        let pq = cinder_engine::media::color::nits_to_pq(203.0);
        let y10 = (64.0 + pq * 876.0).round();
        let rel = cinder_engine::media::color::pq_to_nits((y10 - 64.0) / 876.0) as f32 / 203.0;
        let white = (1000.0f32 / 203.0 - 0.8) / 0.2;
        let x = (rel - 0.8) / 0.2;
        let toned = 0.8 + 0.2 * (x * (1.0 + x / (white * white)) / (1.0 + x)).min(1.0);
        let grey = (cinder_engine::media::color::linear_to_srgb(toned as f64) * 255.0).round() as u8;
        let hdr = p010(5, Yuv { matrix: Matrix::Bt2020, transfer: Transfer::Pq, wide_gamut: true, ..Yuv::HD }, y10 as u16, 512, 512);
        for format in [wgpu::TextureFormat::Rgba8UnormSrgb, wgpu::TextureFormat::Rgba8Unorm] {
            let mut pipeline = Pipeline::new(&device, &queue, format);
            let cases = [
                (copy(&nv12), [255u8, 0, 0]),
                (copy(&bgrx), [50, 200, 10]),
                (copy(&red10), [255, 0, 0]),
                (copy(&full601), [200, 100, 50]),
                (copy(&hdr), [grey; 3]),
            ];
            for (frame, want) in cases {
                let frame_layout = frame.layout;
                let prim = Primitive::new(Surface::EditorViewer, Some(Arc::new(frame)), Look::default());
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
                assert!(px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3), "{format:?} {:?}: got {px:?}, want {want:?}", frame_layout);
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

    /// Through Iced's own renderer, with the device it makes: what a window
    /// shows, for a clip alone and in every transition.
    #[test]
    fn iced_draws_clips_and_transitions() {
        use cinder_engine::media::frame::{FrameBuf, Mix};
        use iced::advanced::renderer::{Headless, Style};
        use iced_runtime::user_interface::{Cache, UserInterface};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let Some(mut renderer) = rt.block_on(<iced::Renderer as Headless>::new(iced::Font::DEFAULT, iced::Pixels(16.0), Some("wgpu"))) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // As decoded: BT.709, limited range.
        let plain = |y: u8, uv: [u8; 2]| {
            let planes = vec![FrameBuf::owned(vec![y; 32 * 32]), FrameBuf::owned(uv.repeat(16 * 16))];
            Arc::new(VideoFrame { id: VideoFrame::next_id(), width: 32, height: 32, layout: Layout::Nv12(Yuv::HD), planes, strides: vec![32, 32], at: 0.0, mix: None })
        };
        let (red, blue) = (plain(63, [102, 240]), plain(32, [240, 118]));
        let close = |got: [u8; 3], want: [u8; 3], what: &str| assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 3), "{what}: {got:?}, not {want:?}");
        let mut centre = |frame: Arc<VideoFrame>| {
            let size = iced::Size::new(32.0, 32.0);
            let view: Element<'_, ()> = surface(Surface::EditorViewer, frame, Look::default());
            let mut ui = UserInterface::build(view, size, Cache::new(), &mut renderer);
            ui.draw(&mut renderer, &iced::Theme::Dark, &Style { text_color: iced::Color::WHITE }, mouse::Cursor::Unavailable);
            drop(ui);
            let px = renderer.screenshot(iced::Size::new(32, 32), 1.0, iced::Color::from_rgb8(0, 255, 0));
            let i = (16 * 32 + 16) * 4;
            [px[i], px[i + 1], px[i + 2]]
        };
        close(centre(red.clone()), [255, 0, 0], "a clip alone");
        for kind in [TransitionKind::Crossfade, TransitionKind::Black, TransitionKind::Slide, TransitionKind::Wipe, TransitionKind::Zoom] {
            let mut at = |progress| centre(Arc::new(VideoFrame::mixed(Mix { from: red.clone(), to: blue.clone(), kind, progress }, (32, 32), 0.0)));
            close(at(0.0), [255, 0, 0], &format!("{kind:?} at its start"));
            close(at(1.0), [0, 0, 255], &format!("{kind:?} at its end"));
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
        let (device, queue) = rt.block_on(adapter.request_device(&window_device())).unwrap();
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
        let frame = VideoFrame { id: 9, width: sw, height: sh, layout: Layout::Bgrx, planes: vec![FrameBuf::owned(px)], strides: vec![(sw * 4) as usize], at: 0.0, mix: None };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut pipeline = Pipeline::new(&device, &queue, format);
        let prim = Primitive::new(Surface::EditorViewer, Some(Arc::new(frame)), Look::default());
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
        let p = planes_of(Layout::Nv12(Yuv::HD), 1279, 719);
        assert_eq!((p[1].1, p[1].2), (640, 360));
        assert_eq!(planes_of(Layout::Bgrx, 10, 10).len(), 1);
    }
}

#[cfg(test)]
#[path = "video_qa.rs"]
mod qa;

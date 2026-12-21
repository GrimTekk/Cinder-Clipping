//! Picture quality and playback checks against a real clip, for tuning the
//! player. Ignored by default; run with
//!
//! ```sh
//! CINDER_QA_CLIP=/path/to/clip.mkv cargo test -p cinder-app --release qa_ -- --ignored --nocapture
//! ```
//!
//! - `qa_picture`: one frame drawn through the real wgpu pipeline at popup
//!   and fullscreen sizes, compared (PSNR) with FFmpeg's Lanczos scaling of
//!   the very same decoded frame.
//! - `qa_playback`: a few seconds played as the popup plays them: frames
//!   delivered, their cadence, and the CPU time it cost.

use super::*;
use cinder_core::timeline::Timeline;
use cinder_engine::media::{player, thumbs};
use iced::widget::shader::{Pipeline as _, Primitive as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn clip() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("CINDER_QA_CLIP")?);
    p.exists().then_some(p)
}

fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let adapter = rt.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    eprintln!("GPU: {}", adapter.get_info().name);
    rt.block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

fn segments(path: &std::path::Path) -> (Arc<Vec<player::Segment>>, thumbs::MediaInfo) {
    let info = thumbs::info(path).expect("probe clip");
    let mut tl = Timeline::default();
    tl.add_clip(path.to_path_buf(), info.duration, info.width, info.height, info.fps, info.audio_tracks);
    (Arc::new(player::segments(&tl)), info)
}

/// The frame at `at`, decoded as the player would with this height cap.
fn decode(path: &std::path::Path, max_height: u32, at: f64) -> Arc<VideoFrame> {
    let (segs, _) = segments(path);
    let (tx, rx) = std::sync::mpsc::channel();
    let p = player::Previewer::spawn(max_height, 60.0, move |o| tx.send(o).is_ok());
    p.send(player::Request::Show { segments: segs, at, token: 1 });
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("decoder output") {
            player::Output::Frame { frame, .. } => return frame,
            player::Output::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
}

/// Draw `frame` into a `w`×`h` RGBA target and return its RGB bytes.
fn render(device: &wgpu::Device, queue: &wgpu::Queue, frame: Arc<VideoFrame>, w: u32, h: u32) -> Vec<u8> {
    let mut pipeline = Pipeline::new(device, queue, wgpu::TextureFormat::Rgba8Unorm);
    draw(&mut pipeline, device, queue, frame, w, h, true)
}

/// GPU milliseconds to draw `frame` at `w`×`h` (already uploaded), averaged.
fn draw_ms(device: &wgpu::Device, queue: &wgpu::Queue, frame: Arc<VideoFrame>, w: u32, h: u32) -> f64 {
    let mut pipeline = Pipeline::new(device, queue, wgpu::TextureFormat::Rgba8Unorm);
    draw(&mut pipeline, device, queue, frame.clone(), w, h, false);
    let t = Instant::now();
    for _ in 0..50 {
        draw(&mut pipeline, device, queue, frame.clone(), w, h, false);
    }
    t.elapsed().as_secs_f64() * 1000.0 / 50.0
}

fn draw(pipeline: &mut Pipeline, device: &wgpu::Device, queue: &wgpu::Queue, frame: Arc<VideoFrame>, w: u32, h: u32, read: bool) -> Vec<u8> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let prim = Primitive { which: Surface::ClipViewer, frame };
    let bounds = Rectangle { x: 0.0, y: 0.0, width: w as f32, height: h as f32 };
    prim.prepare(pipeline, device, queue, &bounds, &Viewport::with_physical_size(iced::Size::new(w, h), 1.0));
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
        prim.draw(pipeline, &mut pass);
    }
    if !read {
        queue.submit([enc.finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        return Vec::new();
    }
    let row = (w * 4).div_ceil(256) * 256;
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
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let i = (y * row + x * 4) as usize;
            rgb.extend_from_slice(&data[i..i + 3]);
        }
    }
    rgb
}

/// FFmpeg's reference: the native-size NV12 or P010 frame scaled with
/// Lanczos to `w`×`h`, honouring its range, matrix and chroma position.
/// None for wide-gamut or HDR frames, which FFmpeg's scaler can't map.
fn reference(native: &VideoFrame, w: u32, h: u32) -> Option<Vec<u8>> {
    let (c, bytes, pix) = match native.layout {
        Layout::Nv12(c) => (c, 1, "nv12"),
        Layout::P010(c) => (c, 2, "p010le"),
        Layout::Bgrx => return None,
    };
    if c.wide_gamut || c.transfer != Transfer::Sdr {
        return None;
    }
    let (fw, fh) = (native.width as usize, native.height as usize);
    let mut raw = Vec::with_capacity(fw * fh * 3 / 2 * bytes);
    for y in 0..fh {
        raw.extend_from_slice(&native.planes[0][y * native.strides[0]..y * native.strides[0] + fw * bytes]);
    }
    for y in 0..fh / 2 {
        raw.extend_from_slice(&native.planes[1][y * native.strides[1]..y * native.strides[1] + fw * bytes]);
    }
    let tmp = std::env::temp_dir().join(format!("cinder-qa-{}.yuv", std::process::id()));
    std::fs::write(&tmp, &raw).unwrap();
    let matrix = match c.matrix {
        Matrix::Bt601 => "bt601",
        Matrix::Bt709 => "bt709",
        Matrix::Bt2020 => "bt2020",
    };
    let range = if c.full_range { "pc" } else { "tv" };
    let hpos = if c.chroma_left { 0 } else { 128 };
    let vf = format!(
        "scale={w}:{h}:flags=lanczos+accurate_rnd+full_chroma_int:in_color_matrix={matrix}:in_range={range}:out_range=pc:in_h_chr_pos={hpos}:in_v_chr_pos=128,format=rgb24"
    );
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "rawvideo", "-pix_fmt", pix, "-s", &format!("{fw}x{fh}"), "-i"])
        .arg(&tmp)
        .args(["-vf", &vf, "-f", "rawvideo", "-"])
        .output()
        .expect("run ffmpeg");
    let _ = std::fs::remove_file(&tmp);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Some(out.stdout)
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mse = a.iter().zip(b).map(|(x, y)| (*x as f64 - *y as f64).powi(2)).sum::<f64>() / a.len() as f64;
    if mse == 0.0 { f64::INFINITY } else { 10.0 * (255.0f64 * 255.0 / mse).log10() }
}

/// Picture quality at popup and fullscreen sizes, with the old 1080p cap
/// and with the current one.
#[test]
#[ignore]
fn qa_picture() {
    let Some(path) = clip() else { return eprintln!("set CINDER_QA_CLIP") };
    let Some((device, queue)) = gpu() else { return eprintln!("no GPU") };
    let (_, info) = segments(&path);
    let at = (info.duration * 0.4).max(0.0);
    let native = decode(&path, 4320, at);
    eprintln!("clip {}x{} @ {:.0} fps, frame at {at:.2}s, decoded as {:?}", info.width, info.height, info.fps, native.layout);
    let sizes = [("popup 1056x594", 1056u32, 594u32), ("fullscreen 1920x1080", 1920, 1080), ("fullscreen 2560x1440", 2560, 1440)];
    for (cap_name, cap) in [("decode capped at 1080p", 1080u32), ("decode at native size", 4320)] {
        let frame = if cap >= native.height { native.clone() } else { decode(&path, cap, at) };
        for (name, w, h) in sizes {
            let got = render(&device, &queue, frame.clone(), w, h);
            let ms = draw_ms(&device, &queue, frame.clone(), w, h);
            match reference(&native, w, h) {
                Some(want) => eprintln!("{cap_name:24} {name:22} PSNR {:.2} dB, {ms:.2} ms per draw", psnr(&got, &want)),
                None => {
                    let mean = got.iter().map(|&v| v as f64).sum::<f64>() / got.len() as f64;
                    eprintln!("{cap_name:24} {name:22} (no reference for HDR/wide gamut) mean level {mean:.0}, {ms:.2} ms per draw");
                }
            }
        }
    }
}

fn cpu_seconds() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
    t(u.ru_utime) + t(u.ru_stime)
}

/// Four seconds of playback as the popup plays it, drawn by a simulated
/// 60 Hz screen: new frames per second, how even their spacing is, how
/// often a refresh repeats the last frame, and CPU cost.
#[test]
#[ignore]
fn qa_playback() {
    let Some(path) = clip() else { return eprintln!("set CINDER_QA_CLIP") };
    let (segs, info) = segments(&path);
    let from = (info.duration * 0.2).min((info.duration - 4.5).max(0.0));
    player::set_display_refresh(60.0);
    let tick = Duration::from_micros(16_667);
    let (tx, rx) = std::sync::mpsc::channel();
    let p = player::Previewer::spawn(2160, 240.0, move |o| tx.send(o).is_ok());
    // Warm up the decoder (opening it is not playback).
    p.send(player::Request::Show { segments: segs.clone(), at: from, token: 1 });
    while !matches!(rx.recv_timeout(Duration::from_secs(20)).unwrap(), player::Output::Frame { .. }) {}
    let (cpu0, t0) = (cpu_seconds(), Instant::now());
    p.send(player::Request::Play { segments: segs.clone(), from, token: 2, audio: None });
    let (mut at, mut repeats, mut ticks) = (Vec::new(), 0, 0);
    let mut next_tick = Instant::now();
    while t0.elapsed() < Duration::from_secs(4) {
        next_tick += tick;
        std::thread::sleep(next_tick.saturating_duration_since(Instant::now()));
        match p.queue().take(2, player::present_by(Instant::now())) {
            Some((_, f)) => at.push(f.at),
            None if !at.is_empty() => repeats += 1,
            None => continue,
        }
        ticks += 1;
    }
    p.send(player::Request::Stop);
    let (cpu, wall) = (cpu_seconds() - cpu0, t0.elapsed().as_secs_f64());
    let gaps: Vec<f64> = at.windows(2).map(|w| (w[1] - w[0]) * 1000.0).collect();
    let mean = gaps.iter().sum::<f64>() / gaps.len().max(1) as f64;
    let sd = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len().max(1) as f64).sqrt();
    eprintln!(
        "60 Hz screen: {:5.1} new frames/s, gap {mean:.1} ± {sd:.1} ms (min {:.1}, max {:.1}), {repeats}/{ticks} refreshes repeated a frame, CPU {:.0}% of one core",
        at.len() as f64 / wall,
        gaps.iter().cloned().fold(f64::MAX, f64::min),
        gaps.iter().cloned().fold(0.0, f64::max),
        cpu / wall * 100.0
    );
}

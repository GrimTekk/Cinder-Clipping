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
    rt.block_on(adapter.request_device(&super::window_device())).ok()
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
    let prim = Primitive::new(Surface::ClipViewer, Some(frame), Look::default());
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

/// Every transition drawn by the viewer's shader and by the exporter, at the
/// same moments: the same picture.
#[test]
#[ignore = "renders and compares videos"]
fn qa_transitions() {
    use cinder_core::timeline::{ExportQuality, TransitionKind};
    let Some((device, queue)) = gpu() else { return };
    let dir = std::env::var_os("CINDER_QA_OUT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("transitions");
    std::fs::create_dir_all(&dir).unwrap();
    let ffmpeg = |args: &[&str], out: &std::path::Path| {
        assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(out).status().unwrap().success());
    };
    // Moving pictures of different shapes, so timing and fitting both show.
    let (a, b) = (dir.join("a.mkv"), dir.join("b.mkv"));
    let tags = ["-pix_fmt", "yuv420p", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv", "-c:v", "libx264", "-crf", "8", "-preset", "ultrafast"];
    ffmpeg(&[&["-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=3"][..], &tags].concat(), &a);
    ffmpeg(&[&["-f", "lavfi", "-i", "smptehdbars=s=960x720:r=30:d=3,hue=H=t"][..], &tags].concat(), &b);
    let mut worst = (f64::INFINITY, 0.0f64);
    let frames = [30u64, 47, 52, 60, 68, 73, 80];
    for kind in TransitionKind::ALL {
        let mut tl = Timeline::default();
        let ia = tl.add_clip(a.clone(), 3.0, 1280, 720, 30.0, 0);
        let ib = tl.add_clip(b.clone(), 3.0, 960, 720, 30.0, 0);
        tl.set_out(ia, 2.0);
        tl.set_in(ib, 0.25); // less than the transition wants: held at the start
        let t = tl.add_transition(1, kind).unwrap();
        tl.set_transition(t, 0.5, 0.5);
        tl.export.quality = ExportQuality::High;
        let out = dir.join(format!("{kind:?}.mp4"));
        let plan = cinder_engine::media::render::plan(&tl, &out).unwrap();
        cinder_engine::media::render::run(&plan, |_| {}, &std::sync::atomic::AtomicBool::new(false)).unwrap_or_else(|e| panic!("{e}\n{}", plan.graph));
        let made = thumbs::info(&out).unwrap();
        assert!((made.duration - tl.duration()).abs() < 0.05, "{} is as long as its clips", made.duration);
        let pick = frames.map(|f| format!("eq(n\\,{f})")).join("+");
        ffmpeg(&["-i", out.to_str().unwrap(), "-vf", &format!("select={pick}"), "-fps_mode", "passthrough", "-start_number", "0"], &dir.join(format!("{kind:?}-%d-export.png")));
        let segs = Arc::new(player::segments(&tl));
        let (tx, rx) = std::sync::mpsc::channel();
        let p = player::Previewer::spawn(2160, 60.0, move |o| tx.send(o).is_ok());
        for (i, frame) in frames.into_iter().enumerate() {
            let at = frame as f64 / 30.0 + 1e-6;
            p.send(player::Request::Show { segments: segs.clone(), at, token: frame });
            let shown = match rx.recv_timeout(Duration::from_secs(20)).expect("decoder output") {
                player::Output::Frame { frame, .. } => frame,
                o => panic!("{o:?}"),
            };
            assert_eq!(shown.mix.is_some(), (45..75).contains(&frame));
            let seen = render(&device, &queue, shown, 1280, 720);
            let made = image::open(dir.join(format!("{kind:?}-{i}-export.png"))).unwrap().to_rgb8();
            if frame == 60 {
                image::RgbImage::from_raw(1280, 720, seen.clone()).unwrap().save(dir.join(format!("{kind:?}-{i}-viewer.png"))).unwrap();
            }
            let db = psnr(&seen, made.as_raw());
            let sum = |v: &[u8]| v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64;
            let brighter = (sum(&seen) - sum(made.as_raw())).abs();
            println!("{kind:?} at {frame}: {db:.1} dB, brightness {brighter:.1} off");
            worst = (worst.0.min(db), worst.1.max(brighter));
        }
    }
    // (Being a pixel off while sliding costs a test pattern's hard edges a few dB.)
    assert!(worst.0 > 23.0 && worst.1 < 3.0, "the viewer and the export differ: {worst:?}");
}

/// Playback across transitions, two of them between pieces of one file:
/// frames keep coming at their pace, in order, without a gap at either end.
#[test]
#[ignore = "plays in real time"]
fn qa_transition_playback() {
    use cinder_core::timeline::TransitionKind;
    let Some(path) = clip() else { return };
    let info = thumbs::info(&path).unwrap();
    let mut tl = Timeline::default();
    for (from, to) in [(0.5, 2.0), (4.0, 5.5), (2.5, 4.0)] {
        let id = tl.add_clip(path.clone(), info.duration, info.width, info.height, info.fps, info.audio_tracks);
        tl.set_out(id, to);
        tl.set_in(id, from);
    }
    for i in [1, 2] {
        let t = tl.add_transition(i, TransitionKind::Crossfade).unwrap();
        tl.set_transition(t, 0.3, 0.3);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let p = player::Previewer::spawn(2160, 60.0, move |o| tx.send(o).is_ok());
    p.send(player::Request::Play { segments: Arc::new(player::segments(&tl)), from: 0.0, token: 1, audio: None });
    let queue = p.queue();
    let began = Instant::now();
    let (mut shown, mut late): (Vec<(f64, bool)>, f64) = (Vec::new(), 0.0);
    let mut start = None;
    while began.elapsed() < Duration::from_secs(10) {
        if let Some((_, f)) = queue.take(1, Instant::now()) {
            let t0 = *start.get_or_insert(Instant::now());
            late = late.max(t0.elapsed().as_secs_f64() - f.at);
            shown.push((f.at, f.mix.is_some()));
        }
        match rx.try_recv() {
            Ok(player::Output::Ended { .. }) => break,
            Ok(player::Output::Error { message, .. }) => panic!("{message}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    let gap = shown.windows(2).map(|w| w[1].0 - w[0].0).fold(0.0, f64::max);
    println!("{} frames, {} mixed, widest gap {:.1} ms, latest {:.1} ms", shown.len(), shown.iter().filter(|s| s.1).count(), gap * 1000.0, late * 1000.0);
    assert!(shown.windows(2).all(|w| w[1].0 > w[0].0), "in order");
    assert!(shown.last().unwrap().0 > 4.4 && began.elapsed() < Duration::from_secs(7));
    assert!(gap < 0.07, "a hitch of {:.0} ms", gap * 1000.0);
    for (at, mixed) in &shown {
        assert_eq!(*mixed, (at - 1.5).abs() < 0.299 || (at - 3.0).abs() < 0.299 || (*mixed && ((at - 1.5).abs() < 0.301 || (at - 3.0).abs() < 0.301)), "at {at}");
    }
}

/// What the shader costs the GPU itself, by its own clock: the number to
/// watch for integrated GPUs, which have a small fraction of a gaming card's
/// speed. (`draw_ms` includes handing the work over.)
#[test]
#[ignore = "measures the GPU"]
fn qa_shader_cost() {
    use cinder_engine::media::frame::FrameBuf;
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let Ok(adapter) = rt.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else { return };
    if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        return eprintln!("this GPU has no clock to read");
    }
    let (device, queue) = rt.block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features: wgpu::Features::TIMESTAMP_QUERY, ..super::window_device() })).unwrap();
    println!("GPU: {}", adapter.get_info().name);
    let picture = |w: u32, h: u32| {
        Arc::new(VideoFrame {
            id: VideoFrame::next_id(),
            width: w,
            height: h,
            layout: Layout::Nv12(Yuv::HD),
            planes: vec![FrameBuf::owned((0..w * h).map(|i| (i * 7 % 219 + 16) as u8).collect()), FrameBuf::owned(vec![128; (w * h / 2) as usize])],
            strides: vec![w as usize; 2],
            at: 0.0,
            mix: None,
        })
    };
    for (name, (sw, sh), (w, h)) in [
        ("1440p in the popup", (2560, 1440), (1056, 594)),
        ("1440p at 1080p", (2560, 1440), (1920, 1080)),
        ("4K in the popup", (3840, 2160), (1056, 594)),
        ("4K at 1080p", (3840, 2160), (1920, 1080)),
        ("1080p at 1080p", (1920, 1080), (1920, 1080)),
    ] {
        let prim = Primitive::new(Surface::EditorViewer, Some(picture(sw, sh)), Look::default());
        let mut pipeline = Pipeline::new(&device, &queue, wgpu::TextureFormat::Rgba8Unorm);
        let bounds = Rectangle { x: 0.0, y: 0.0, width: w as f32, height: h as f32 };
        prim.prepare(&mut pipeline, &device, &queue, &bounds, &Viewport::with_physical_size(iced::Size::new(w, h), 1.0));
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let clock = device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 });
        let ticks = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 256, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 256, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut times: Vec<f64> = (0..60)
            .map(|_| {
                let mut enc = device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                        timestamp_writes: Some(wgpu::RenderPassTimestampWrites { query_set: &clock, beginning_of_pass_write_index: Some(0), end_of_pass_write_index: Some(1) }),
                        ..Default::default()
                    });
                    // Eight draws, so that the card's clock settles up.
                    for _ in 0..8 {
                        prim.draw(&pipeline, &mut pass);
                    }
                }
                enc.resolve_query_set(&clock, 0..2, &ticks, 0);
                enc.copy_buffer_to_buffer(&ticks, 0, &read, 0, 16);
                queue.submit([enc.finish()]);
                read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                let d = read.slice(..).get_mapped_range();
                let at = |i: usize| u64::from_le_bytes(d[i * 8..i * 8 + 8].try_into().unwrap());
                let ms = (at(1) - at(0)) as f64 * queue.get_timestamp_period() as f64 / 1e6 / 8.0;
                drop(d);
                read.unmap();
                ms
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!("{name:20} {:.3} ms", times[times.len() / 2]);
    }
}

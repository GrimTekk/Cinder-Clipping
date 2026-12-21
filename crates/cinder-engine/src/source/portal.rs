//! Wayland screen capture through xdg-desktop-portal + PipeWire.
//!
//! 1. Ask the ScreenCast portal for a monitor or window (the picker only
//!    shows the first time; afterwards the saved restore token is used).
//! 2. Open the PipeWire remote the portal hands back and connect a video
//!    stream to the shared node.
//! 3. Copy each frame (shared-memory BGRx, or packed 10-bit RGB when 10-bit
//!    encoding is on and the desktop offers it) into a recycled buffer and
//!    post it to the session's mailbox for the encoder, preview and
//!    screenshots. When the desktop says the frames are HDR (PQ transfer),
//!    they are marked so, for tone mapping or HDR10 files.
//!
//! When the VAAPI encoder records 8-bit SDR, frames are first asked for as
//! DMA-BUFs (linear, which every desktop and GPU can share): the desktop
//! hands over the frame it has on the GPU instead of copying it into memory
//! inside its render loop, which is what made games stutter. Each one is
//! converted on the GPU (`media::gpu`) and encoded from there. A desktop that
//! can't share DMA-BUFs, or a conversion that fails, falls back to the
//! memory copy above, which works on every compositor and GPU.

use super::{FrameSink, SourceEvent};
use crate::media::color::{FrameFormat, SourceColor};
use crate::media::RawVideoFrame;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType, StartCastOptions};
use ashpd::desktop::{CreateSessionOptions, PersistMode};
use pipewire as pw;
use pw::spa;
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::Pod;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

pub struct PortalOptions {
    pub restore_token: Option<String>,
    pub show_cursor: bool,
    /// Ask for a window instead of a whole monitor.
    pub allow_windows: bool,
}

struct Negotiated {
    node_id: u32,
    fd: OwnedFd,
    /// Kept for the life of the capture; closed when it ends so the
    /// desktop's "screen is being shared" indicator goes away.
    session: ashpd::desktop::Session<Screencast>,
    _proxy: Screencast,
    /// The shared stream's size, for naming the screen.
    size: Option<(i32, i32)>,
}

async fn negotiate(opts: PortalOptions, sink: FrameSink) -> Result<Negotiated, String> {
    crate::dbus::ensure_registered().await;
    let proxy = Screencast::new().await.map_err(|e| format!("Screen capture portal not available: {e}"))?;
    let session = proxy.create_session(CreateSessionOptions::default()).await.map_err(|e| format!("Could not start a capture session: {e}"))?;
    let mut sources = SourceType::MONITOR;
    if opts.allow_windows {
        sources |= SourceType::WINDOW;
    }
    let cursor = if opts.show_cursor { CursorMode::EMBEDDED } else { CursorMode::HIDDEN };
    proxy
        .select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_cursor_mode(cursor)
                .set_sources(sources)
                .set_multiple(false)
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(opts.restore_token.as_deref()),
        )
        .await
        .map_err(|e| format!("Source selection failed: {e}"))?;
    let streams = proxy
        .start(&session, None, StartCastOptions::default())
        .await
        .map_err(|e| format!("Could not start capture: {e}"))?
        .response()
        .map_err(|e| format!("Screen sharing was cancelled or refused ({e})"))?;
    if let Some(token) = streams.restore_token() {
        sink.event(SourceEvent::RestoreToken(token.to_owned()));
    }
    let stream = streams.streams().first().ok_or("The portal returned no streams")?;
    let node_id = stream.pipe_wire_node_id();
    let size = stream.size();
    let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.map_err(|e| format!("Could not open PipeWire remote: {e}"))?;
    Ok(Negotiated { node_id, fd, session, _proxy: proxy, size })
}

/// Open a screen-share session and capture from it until the sink is
/// stopped. All portal traffic runs on the shared D-Bus runtime, so the
/// session outlives encoder and audio restarts.
pub fn run(sink: FrameSink, opts: PortalOptions, epoch: Instant) {
    std::thread::Builder::new()
        .name("cinder-portal".into())
        .spawn(move || {
            crate::yield_to_games();
            let neg = match crate::dbus::block_on(negotiate(opts, sink.clone())) {
                Ok(v) => v,
                Err(e) => return sink.event(SourceEvent::Failed(e)),
            };
            if sink.stopped() {
                // Capture was no longer wanted by the time the user answered.
                let session = neg.session;
                crate::dbus::block_on(async move {
                    let _ = session.close().await;
                });
                return;
            }
            sink.event(SourceEvent::Started(neg.size));
            let Negotiated { node_id, fd, session, _proxy, .. } = neg;
            if let Err(e) = capture(node_id, fd, &sink, epoch) {
                sink.event(SourceEvent::Failed(format!("PipeWire capture failed: {e}")));
            }
            crate::dbus::block_on(async move {
                let _ = session.close().await;
                drop(_proxy);
            });
        })
        .expect("spawn portal thread");
}

struct UserData {
    format: VideoInfoRaw,
    color: SourceColor,
    sink: FrameSink,
    epoch: Instant,
    gate: super::FrameGate,
    /// The desktop agreed to share DMA-BUFs (with this modifier).
    dmabuf: Option<u64>,
    conv: Option<crate::media::gpu::DmabufConverter>,
}

/// `spa_video_transfer_function` values for PQ and HLG. Named here because
/// older libspa headers stop before them; the values are fixed (they mirror
/// GStreamer's `GstVideoTransferFunction`).
const SPA_TRANSFER_SMPTE2084: u32 = 14;
const SPA_TRANSFER_ARIB_STD_B67: u32 = 15;

/// How a negotiated format's pixels are laid out, and whether red and blue
/// have to be swapped to get BGRx.
fn layout(f: VideoFormat) -> Option<(FrameFormat, bool)> {
    Some(match f {
        VideoFormat::BGRx | VideoFormat::BGRA => (FrameFormat::Bgrx, false),
        VideoFormat::RGBx | VideoFormat::RGBA => (FrameFormat::Bgrx, true),
        VideoFormat::xRGB_210LE | VideoFormat::ARGB_210LE => (FrameFormat::X2Rgb10, false),
        VideoFormat::xBGR_210LE | VideoFormat::ABGR_210LE => (FrameFormat::X2Bgr10, false),
        _ => return None,
    })
}

/// The formats we accept, preferred first. 8-bit first unless 10-bit is
/// wanted; either way the other kind is still accepted, so a desktop that
/// only offers one of them still works. With `gpu`, the same 8-bit formats
/// are offered as linear DMA-BUFs first; the desktop picks the first it can
/// do.
fn format_params(prefer_10bit: bool, max_fps: u32, gpu: bool) -> Result<Vec<Vec<u8>>, pw::Error> {
    let eight = [VideoFormat::BGRx, VideoFormat::BGRA, VideoFormat::RGBx, VideoFormat::RGBA];
    let ten = [VideoFormat::xRGB_210LE, VideoFormat::xBGR_210LE, VideoFormat::ARGB_210LE, VideoFormat::ABGR_210LE];
    let order: Vec<VideoFormat> = if prefer_10bit { ten.iter().chain(eight.iter()).copied().collect() } else { eight.iter().chain(ten.iter()).copied().collect() };
    let mut out = Vec::new();
    if gpu && !prefer_10bit {
        out.push(enum_format(&eight, max_fps, true)?);
    }
    out.push(enum_format(&order, max_fps, false)?);
    Ok(out)
}

fn enum_format(order: &[VideoFormat], max_fps: u32, linear_dmabuf: bool) -> Result<Vec<u8>, pw::Error> {
    let formats = pw::spa::pod::Value::Choice(pw::spa::pod::ChoiceValue::Id(pw::spa::utils::Choice(
        pw::spa::utils::ChoiceFlags::empty(),
        pw::spa::utils::ChoiceEnum::Enum { default: pw::spa::utils::Id(order[0].as_raw()), alternatives: order.iter().map(|f| pw::spa::utils::Id(f.as_raw())).collect() },
    )));
    let mut obj = pw::spa::pod::object!(
        pw::spa::utils::SpaTypes::ObjectParamFormat,
        pw::spa::param::ParamType::EnumFormat,
        pw::spa::pod::property!(pw::spa::param::format::FormatProperties::MediaType, Id, pw::spa::param::format::MediaType::Video),
        pw::spa::pod::property!(pw::spa::param::format::FormatProperties::MediaSubtype, Id, pw::spa::param::format::MediaSubtype::Raw),
        pw::spa::pod::Property::new(pw::spa::param::format::FormatProperties::VideoFormat.as_raw(), formats),
        pw::spa::pod::property!(
            pw::spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle { width: 1920, height: 1080 },
            spa::utils::Rectangle { width: 1, height: 1 },
            spa::utils::Rectangle { width: 8192, height: 8192 }
        ),
        pw::spa::pod::property!(
            pw::spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: 60, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction { num: 1000, denom: 1 }
        ),
        // No more than is recorded: the desktop then copies fewer frames.
        pw::spa::pod::property!(
            pw::spa::param::format::FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: if max_fps == 0 { 1000 } else { max_fps }, denom: 1 },
            spa::utils::Fraction { num: 1, denom: 1 },
            spa::utils::Fraction { num: if max_fps == 0 { 1000 } else { max_fps }, denom: 1 }
        ),
    );
    if linear_dmabuf {
        // Only linear: it can be shared between any producer and VAAPI, and
        // still be read on the CPU for a screenshot.
        let m = crate::media::gpu::MOD_LINEAR as i64;
        obj.properties.push(pw::spa::pod::Property {
            key: pw::spa::param::format::FormatProperties::VideoModifier.as_raw(),
            flags: pw::spa::pod::PropertyFlags::MANDATORY,
            value: pw::spa::pod::Value::Choice(pw::spa::pod::ChoiceValue::Long(pw::spa::utils::Choice(
                pw::spa::utils::ChoiceFlags::empty(),
                pw::spa::utils::ChoiceEnum::Enum { default: m, alternatives: vec![m] },
            ))),
        });
    }
    Ok(pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &pw::spa::pod::Value::Object(obj))
        .map_err(|_| pw::Error::CreationFailed)?
        .0
        .into_inner())
}

/// The buffer kinds we take for the negotiated format: DMA-BUFs when the
/// desktop agreed to share them, shared memory otherwise.
fn buffers_param(dmabuf: bool) -> Result<Vec<u8>, pw::Error> {
    let types: i32 = if dmabuf { 1 << libspa_sys::SPA_DATA_DmaBuf } else { (1 << libspa_sys::SPA_DATA_MemFd) | (1 << libspa_sys::SPA_DATA_MemPtr) };
    let obj = pw::spa::pod::object!(
        pw::spa::utils::SpaTypes::ObjectParamBuffers,
        pw::spa::param::ParamType::Buffers,
        pw::spa::pod::Property::new(libspa_sys::SPA_PARAM_BUFFERS_dataType, pw::spa::pod::Value::Int(types)),
    );
    Ok(pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &pw::spa::pod::Value::Object(obj))
        .map_err(|_| pw::Error::CreationFailed)?
        .0
        .into_inner())
}

/// The DRM fourcc of an 8-bit format, as shared in a DMA-BUF.
fn drm_fourcc(f: VideoFormat) -> Option<u32> {
    use crate::media::gpu::*;
    Some(match f {
        VideoFormat::BGRx => XRGB8888,
        VideoFormat::BGRA => ARGB8888,
        VideoFormat::RGBx => XBGR8888,
        VideoFormat::RGBA => ABGR8888,
        _ => return None,
    })
}

/// Serialised pods, as the slice of `&Pod` PipeWire wants.
fn pods(values: &[Vec<u8>]) -> Option<Vec<&Pod>> {
    values.iter().map(|v| Pod::from_bytes(v)).collect()
}

fn capture(node_id: u32, fd: OwnedFd, sink: &FrameSink, epoch: Instant) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_fd_rc(fd, None)?;

    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "cinder-screen",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;

    let data = UserData { format: Default::default(), color: SourceColor::Sdr, sink: sink.clone(), epoch, gate: Default::default(), dmabuf: None, conv: None };
    let ml = mainloop.clone();
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(move |_, ud, _old, new| {
            if let pw::stream::StreamState::Error(e) = &new {
                ud.sink.event(SourceEvent::Failed(format!("PipeWire stream error: {e}")));
                ml.quit();
            }
            if matches!(new, pw::stream::StreamState::Unconnected) {
                ud.sink.event(SourceEvent::Ended);
                ml.quit();
            }
        })
        .param_changed(|stream, ud, id, param| {
            let Some(param) = param else { return };
            if id != pw::spa::param::ParamType::Format.as_raw() {
                return;
            }
            if let Ok((pw::spa::param::format::MediaType::Video, pw::spa::param::format::MediaSubtype::Raw)) =
                pw::spa::param::format_utils::parse_format(param)
            {
                let _ = ud.format.parse(param);
                // HDR only when the desktop says so: PQ (or HLG, carried as
                // HDR10 after conversion is not attempted) with BT.2020.
                let transfer = ud.format.transfer_function();
                ud.color = if transfer == SPA_TRANSFER_SMPTE2084 && ud.format.color_primaries() == libspa_sys::SPA_VIDEO_COLOR_PRIMARIES_BT2020 {
                    SourceColor::Hdr10
                } else {
                    if transfer == SPA_TRANSFER_ARIB_STD_B67 {
                        tracing::info!("the screen is HLG; HLG is shown on SDR displays as is, so it is recorded as SDR");
                    }
                    SourceColor::Sdr
                };
                // A modifier means the desktop will share DMA-BUFs.
                let shared = ud.format.flags().bits() & libspa_sys::SPA_VIDEO_FLAG_MODIFIER != 0;
                ud.dmabuf = shared.then(|| ud.format.modifier());
                ud.conv = None;
                tracing::info!(
                    "capture format {:?} {}x{} ({:?}), {}",
                    ud.format.format(),
                    ud.format.size().width,
                    ud.format.size().height,
                    ud.color,
                    if shared { "shared on the GPU (DMA-BUF)" } else { "copied to memory" }
                );
                match buffers_param(shared) {
                    Ok(v) => match Pod::from_bytes(&v) {
                        Some(pod) => {
                            if let Err(e) = stream.update_params(&mut [pod]) {
                                tracing::warn!("could not set the buffer kind: {e}");
                            }
                        }
                        None => tracing::warn!("could not build the buffer kind"),
                    },
                    Err(e) => tracing::warn!("could not build the buffer kind: {e}"),
                }
            }
        })
        .process(|stream, ud| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            // More frames than are recorded: skip the copy (the buffer goes
            // straight back to the desktop).
            let fps = ud.sink.max_fps.load(std::sync::atomic::Ordering::Relaxed);
            if !ud.gate.keep(ud.epoch.elapsed(), fps) {
                return;
            }
            let datas = buffer.datas_mut();
            let Some(d) = datas.first_mut() else { return };
            let (w, h) = (ud.format.size().width, ud.format.size().height);
            if w == 0 || h == 0 {
                return;
            }
            let Some((format, swap)) = layout(ud.format.format()) else { return };
            if let Some(modifier) = ud.dmabuf {
                take_dmabuf(ud, d, w, h, format, swap, modifier);
                return;
            }
            let chunk = d.chunk();
            let stride = if chunk.stride() > 0 { chunk.stride() as usize } else { (w * 4) as usize };
            let offset = chunk.offset() as usize;
            let size = chunk.size() as usize;
            let Some(bytes) = d.data() else { return };
            if size == 0 || offset + stride * h as usize > bytes.len() {
                return; // empty or damaged-only buffer
            }
            // A recycled buffer: no allocation per frame.
            let mut out = ud.sink.pool.get((w * 4 * h) as usize);
            let row = (w * 4) as usize;
            for y in 0..h as usize {
                let src = &bytes[offset + y * stride..offset + y * stride + row];
                let dst = &mut out[y * row..(y + 1) * row];
                dst.copy_from_slice(src);
                if swap {
                    for px in dst.chunks_exact_mut(4) {
                        px.swap(0, 2);
                    }
                }
            }
            let pts_us = ud.epoch.elapsed().as_micros() as i64;
            ud.sink.push(RawVideoFrame { width: w, height: h, stride: row, data: out, pts_us, format, color: ud.color, gpu: None });
        })
        .register()?;

    let prefer = sink.prefer_10bit.load(std::sync::atomic::Ordering::Relaxed);
    let fps_now = std::cell::Cell::new(sink.max_fps.load(std::sync::atomic::Ordering::Relaxed));
    let gpu_on = sink.gpu.lock().map(|g| g.is_some()).unwrap_or(false) && crate::media::gpu::available();
    let gpu_now = std::cell::Cell::new(gpu_on);
    let values = format_params(prefer, fps_now.get(), gpu_on)?;
    let mut params = pods(&values).ok_or(pw::Error::CreationFailed)?;

    stream.connect(
        spa::utils::Direction::Input,
        Some(node_id),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;

    // Poll the stop and pause flags from inside the loop. Pausing
    // deactivates the stream, so the compositor stops producing frames but
    // the share (and its permission) stays open.
    let ml = mainloop.clone();
    let stop_sink = sink.clone();
    let paused_stream = stream.clone();
    let streaming = std::cell::Cell::new(true);
    let prefer_now = std::cell::Cell::new(prefer);
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop_sink.stopped() {
            ml.quit();
            return;
        }
        // 10-bit was switched on or off: offer the formats in the new order
        // and let the desktop renegotiate. The share itself stays open.
        let want10 = stop_sink.prefer_10bit.load(std::sync::atomic::Ordering::Relaxed);
        let fps = stop_sink.max_fps.load(std::sync::atomic::Ordering::Relaxed);
        let gpu = stop_sink.gpu.lock().map(|g| g.is_some()).unwrap_or(false) && crate::media::gpu::available();
        if want10 != prefer_now.get() || fps != fps_now.get() || gpu != gpu_now.get() {
            prefer_now.set(want10);
            fps_now.set(fps);
            gpu_now.set(gpu);
            match format_params(want10, fps, gpu) {
                Ok(values) => match pods(&values) {
                    Some(mut list) => match paused_stream.update_params(&mut list) {
                        Ok(()) => tracing::info!("asked the desktop for {} frames", if want10 { "10-bit" } else { "8-bit" }),
                        Err(e) => tracing::warn!("could not renegotiate the capture format: {e}"),
                    },
                    None => tracing::warn!("could not build the capture format"),
                },
                Err(e) => tracing::warn!("could not build the capture format: {e}"),
            }
        }
        let want = stop_sink.active();
        if want != streaming.get() {
            match paused_stream.set_active(want) {
                Ok(()) => {
                    streaming.set(want);
                    tracing::info!("screen capture {}", if want { "resumed" } else { "paused" });
                }
                Err(e) => tracing::warn!("could not {} the capture stream: {e}", if want { "resume" } else { "pause" }),
            }
        }
    });
    timer.update_timer(Some(Duration::from_millis(100)), Some(Duration::from_millis(100))).into_result()?;

    mainloop.run();
    Ok(())
}

/// One frame shared as a DMA-BUF: converted on the GPU for the encoder, and
/// read on the CPU too when someone asked (a screenshot) or when there is no
/// GPU target any more (the encoder changed; renegotiation follows).
#[allow(clippy::too_many_arguments)]
fn take_dmabuf(ud: &mut UserData, d: &mut spa::buffer::Data, w: u32, h: u32, format: FrameFormat, swap: bool, modifier: u64) {
    use std::sync::atomic::Ordering;
    let fd = d.fd();
    let chunk = d.chunk();
    let (offset, stride) = (chunk.offset(), if chunk.stride() > 0 { chunk.stride() as u32 } else { w * 4 });
    if fd < 0 || chunk.size() == 0 {
        return;
    }
    let pts_us = ud.epoch.elapsed().as_micros() as i64;
    let target = ud.sink.gpu.lock().ok().and_then(|g| *g);
    let mut gpu = None;
    if let (Some(t), Some(fourcc)) = (target, drm_fourcc(ud.format.format())) {
        if !ud.conv.as_ref().is_some_and(|c| c.fits(w, h, fourcc, t.width, t.height, t.full_range)) {
            ud.conv = match crate::media::gpu::DmabufConverter::new(w, h, fourcc, t.width, t.height, t.full_range) {
                Ok(c) => {
                    tracing::info!("converting {w}x{h} on the GPU to {}x{}", t.width, t.height);
                    Some(c)
                }
                Err(e) => {
                    give_up_gpu(ud, &e);
                    None
                }
            };
        }
        if let Some(c) = ud.conv.as_mut() {
            match c.convert(fd, offset, stride, modifier, pts_us) {
                Ok(f) => gpu = Some(std::sync::Arc::new(f)),
                Err(e) => give_up_gpu(ud, &e),
            }
        }
    }
    let want_cpu = ud.sink.want_cpu.load(Ordering::Relaxed) || gpu.is_none();
    let mut data = crate::media::frame::FrameBuf::owned(Vec::new());
    if want_cpu && modifier == crate::media::gpu::MOD_LINEAR {
        let mut out = ud.sink.pool.get((w * 4 * h) as usize);
        if crate::media::gpu::read_linear(fd, offset, stride, w, h, &mut out) {
            if swap {
                for px in out.chunks_exact_mut(4) {
                    px.swap(0, 2);
                }
            }
            data = out;
        }
    }
    if gpu.is_none() && data.is_empty() {
        return;
    }
    let stride = if data.is_empty() { 0 } else { (w * 4) as usize };
    ud.sink.push(RawVideoFrame { width: w, height: h, stride, data, pts_us, format, color: ud.color, gpu });
}

/// Converting on the GPU failed: stop asking for DMA-BUFs (the timer then
/// renegotiates shared memory), and keep going with CPU copies meanwhile.
fn give_up_gpu(ud: &mut UserData, why: &str) {
    tracing::warn!("GPU capture failed, copying frames instead: {why}");
    ud.conv = None;
    if let Ok(mut g) = ud.sink.gpu.lock() {
        *g = None;
    }
}

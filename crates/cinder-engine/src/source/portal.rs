//! Wayland screen capture through xdg-desktop-portal + PipeWire.
//!
//! 1. Ask the ScreenCast portal for a monitor or window (the picker only
//!    shows the first time; afterwards the saved restore token is used).
//! 2. Open the PipeWire remote the portal hands back and connect a video
//!    stream to the shared node.
//! 3. Copy each frame (shared-memory BGRx) out and push it to the encoder.
//!
//! This is the compatible path that works on every compositor and GPU. The
//! zero-copy DMA-BUF path (frames never leave the GPU) is layered on top of
//! it in a later step and falls back to this one.

use super::{FrameSink, SourceEvent};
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
}

async fn negotiate(opts: &PortalOptions, sink: &FrameSink) -> Result<(Negotiated, impl Drop), String> {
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
    let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.map_err(|e| format!("Could not open PipeWire remote: {e}"))?;
    // Keep the session (and its proxy) alive for as long as we capture.
    struct Keep<A, B>(#[allow(dead_code)] A, #[allow(dead_code)] B);
    impl<A, B> Drop for Keep<A, B> {
        fn drop(&mut self) {}
    }
    Ok((Negotiated { node_id, fd }, Keep(proxy, session)))
}

pub fn run(sink: FrameSink, opts: PortalOptions, epoch: Instant) {
    std::thread::Builder::new()
        .name("cinder-portal".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => return sink.event(SourceEvent::Failed(format!("tokio: {e}"))),
            };
            let (neg, keep) = match rt.block_on(negotiate(&opts, &sink)) {
                Ok(v) => v,
                Err(e) => return sink.event(SourceEvent::Failed(e)),
            };
            if let Err(e) = capture(neg, &sink, epoch) {
                sink.event(SourceEvent::Failed(format!("PipeWire capture failed: {e}")));
            }
            drop(keep);
            drop(rt);
        })
        .expect("spawn portal thread");
}

struct UserData {
    format: VideoInfoRaw,
    sink: FrameSink,
    epoch: Instant,
}

fn capture(neg: Negotiated, sink: &FrameSink, epoch: Instant) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_fd_rc(neg.fd, None)?;

    let stream = pw::stream::StreamBox::new(
        &core,
        "cinder-screen",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;

    let data = UserData { format: Default::default(), sink: sink.clone(), epoch };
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
        .param_changed(|_, ud, id, param| {
            let Some(param) = param else { return };
            if id != pw::spa::param::ParamType::Format.as_raw() {
                return;
            }
            if let Ok((pw::spa::param::format::MediaType::Video, pw::spa::param::format::MediaSubtype::Raw)) =
                pw::spa::param::format_utils::parse_format(param)
            {
                let _ = ud.format.parse(param);
                tracing::info!(
                    "capture format {:?} {}x{}",
                    ud.format.format(),
                    ud.format.size().width,
                    ud.format.size().height
                );
            }
        })
        .process(|stream, ud| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let Some(d) = datas.first_mut() else { return };
            let (w, h) = (ud.format.size().width, ud.format.size().height);
            if w == 0 || h == 0 {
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
            let mut out = vec![0u8; (w * 4 * h) as usize];
            let row = (w * 4) as usize;
            let swap = matches!(ud.format.format(), VideoFormat::RGBx | VideoFormat::RGBA);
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
            ud.sink.push(RawVideoFrame { width: w, height: h, stride: row, data: out, pts_us });
        })
        .register()?;

    let obj = pw::spa::pod::object!(
        pw::spa::utils::SpaTypes::ObjectParamFormat,
        pw::spa::param::ParamType::EnumFormat,
        pw::spa::pod::property!(pw::spa::param::format::FormatProperties::MediaType, Id, pw::spa::param::format::MediaType::Video),
        pw::spa::pod::property!(pw::spa::param::format::FormatProperties::MediaSubtype, Id, pw::spa::param::format::MediaSubtype::Raw),
        pw::spa::pod::property!(
            pw::spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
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
    );
    let values: Vec<u8> = pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &pw::spa::pod::Value::Object(obj))
        .map_err(|_| pw::Error::CreationFailed)?
        .0
        .into_inner();
    let mut params = [Pod::from_bytes(&values).ok_or(pw::Error::CreationFailed)?];

    stream.connect(
        spa::utils::Direction::Input,
        Some(neg.node_id),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;

    // Poll the stop flag from inside the loop.
    let ml = mainloop.clone();
    let stop_sink = sink.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop_sink.stopped() {
            ml.quit();
        }
    });
    timer.update_timer(Some(Duration::from_millis(100)), Some(Duration::from_millis(100))).into_result()?;

    mainloop.run();
    Ok(())
}

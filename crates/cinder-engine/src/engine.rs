//! The engine thread: owns the packet ring, the recorder and the capture
//! pipeline, and turns UI commands into actions.

use crate::audio::{self, MixerConfig, MixerControls, Track};
use crate::media::mux::{self, Muxer};
use crate::media::video_enc::VideoEncoder;
use crate::media::{RawVideoFrame, StreamInfo};
use crate::protocol::{Command, EngineStatus, Event, RecordingState, ScreenshotKind};
use crate::ring::{Packet, PacketRing};
use crate::source::{self, FrameSink, SourceEvent};
use cinder_core::config::{AudioMode, Container, GameAction};
use cinder_core::preset::{EncoderBackend, EncoderProfile};
use cinder_core::template::{self, CaptureKind, TemplateContext};
use cinder_core::Config;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// Where frames come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Test pattern + tones. Real encoding and files; no screen access.
    Simulated,
    /// xdg-desktop-portal + PipeWire.
    Portal,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Backend::Simulated => "Simulated",
            Backend::Portal => "Screen capture",
        }
    }
}

/// Everything that arrives at the engine thread.
pub enum EngineMsg {
    Cmd(Command),
    Packets(Vec<Packet>),
    Levels([f32; 4]),
    VideoReady { info: StreamInfo, encoder: String, size: (u32, u32), notes: Vec<String> },
    VideoFailed(String),
    /// Latest frame, kept for screenshots.
    Snapshot(RawVideoFrame),
    Preview(crate::protocol::Preview),
    Source(SourceEvent),
    Game(Option<crate::games::DetectedGame>),
    /// The person finished picking a screenshot area (None: cancelled).
    AreaPicked(ScreenshotKind, Option<crate::area::Rect>),
}

struct Pipeline {
    stop: Arc<AtomicBool>,
    controls: Arc<MixerControls>,
    audio_streams: Vec<(u8, StreamInfo)>,
    video_stream: Option<StreamInfo>,
    profile: EncoderProfile,
    /// Ask the encoder thread for a copy of its next frame (screenshots).
    want_snapshot: Arc<AtomicBool>,
    /// Send small preview frames while the window is open.
    preview: Arc<AtomicBool>,
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Recorder {
    muxer: Muxer,
    path: PathBuf,
    started: Instant,
    paused_total: Duration,
    paused_at: Option<Instant>,
    auto: bool,
    /// Waiting for a video keyframe before writing (start or after resume).
    wait_key: bool,
    last_video_pts: Option<i64>,
    resume_gap_from: Option<i64>,
}

pub struct Engine {
    config: Config,
    backend: Backend,
    events: UnboundedSender<Event>,
    tx: Sender<EngineMsg>,
    epoch: Instant,
    ring: PacketRing,
    pipeline: Option<Pipeline>,
    recorder: Option<Recorder>,
    replay_enabled: bool,
    mic_muted: bool,
    metering: bool,
    game: Option<String>,
    encoder_name: String,
    pending_screenshot: Option<(ScreenshotKind, Option<crate::area::Rect>)>,
    picking_area: bool,
    counter: u32,
    last_status: Instant,
    error: Option<String>,
    detector_stop: Option<Arc<AtomicBool>>,
}

pub fn start(config: Config, backend: Backend, events: UnboundedSender<Event>) -> Sender<EngineMsg> {
    let (tx, rx) = mpsc::channel();
    let tx2 = tx.clone();
    std::thread::Builder::new()
        .name("cinder-engine".into())
        .spawn(move || {
            crate::media::init();
            let mut e = Engine::new(config, backend, events, tx2);
            e.restart_detector();
            e.restart_pipeline();
            e.run(rx);
        })
        .expect("spawn engine thread");
    tx
}

impl Engine {
    fn new(config: Config, backend: Backend, events: UnboundedSender<Event>, tx: Sender<EngineMsg>) -> Self {
        let mut e = Self {
            replay_enabled: config.capture.replay_enabled,
            mic_muted: !config.audio.mic_enabled,
            config,
            backend,
            events,
            tx,
            epoch: Instant::now(),
            ring: PacketRing::new(0, u64::MAX),
            pipeline: None,
            recorder: None,
            metering: true,
            game: None,
            encoder_name: String::new(),
            pending_screenshot: None,
            picking_area: false,
            counter: 0,
            last_status: Instant::now(),
            error: None,
            detector_stop: None,
        };
        e.apply_ring_limits();
        e
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn apply_ring_limits(&mut self) {
        let c = &self.config.capture;
        let secs = c.replay_seconds as i64;
        let ram = c.replay_ram_limit_mb as u64 * 1_000_000;
        if c.replay_spill_to_disk {
            // RAM holds the newest footage up to the limit; the rest spills.
            let dir = Config::cache_dir().join("replay");
            self.ring.set_spill(Some(&dir), c.replay_disk_limit_mb as u64 * 1_000_000);
            self.ring.set_limits(secs * 1_000_000, ram);
        } else {
            // No disk: the memory limit is the only home for the buffer, so
            // footage past it is dropped.
            self.ring.set_spill(None, 0);
            self.ring.set_limits(secs * 1_000_000, ram);
        }
    }

    /// The profile to encode with. The simulated backend uses a small,
    /// cheap software profile so it runs anywhere.
    fn profile(&self) -> EncoderProfile {
        let mut p = self.config.capture.profile();
        if self.backend == Backend::Simulated {
            p.width = p.width.min(640);
            p.height = p.height.min(360);
            p.fps = p.fps.min(30);
            p.backend = EncoderBackend::Software;
            p.codec = cinder_core::preset::Codec::H264;
            p.bit_depth = 8;
            p.bitrate_kbps = p.bitrate_kbps.min(2_000);
            p.max_bitrate_kbps = p.max_bitrate_kbps.min(3_000);
        }
        p
    }

    fn audio_tracks(&self) -> Vec<Track> {
        let a = &self.config.audio;
        let mut t = Vec::new();
        if a.master_enabled {
            t.push(Track::Master);
        }
        t.push(Track::Game);
        if a.mic_enabled {
            t.push(Track::Mic);
        }
        if a.comms_enabled {
            t.push(Track::Comms);
        }
        t
    }

    fn restart_pipeline(&mut self) {
        if let Some(rec) = self.recorder.take() {
            self.finish_recording(rec);
        }
        self.pipeline = None;
        self.ring.clear();
        self.encoder_name.clear();
        self.error = None;
        if !self.replay_enabled && self.recorder.is_none() && self.backend == Backend::Portal && !self.wants_capture() {
            self.emit(Event::Status(self.status()));
            return;
        }

        let stop = Arc::new(AtomicBool::new(false));
        let profile = self.profile();
        let controls = MixerControls::new(self.mic_muted, self.config.audio.mic_gain_db);
        controls.metering.store(self.metering, Ordering::Relaxed);

        // Audio.
        let mixer_cfg = MixerConfig {
            tracks: self.audio_tracks(),
            bitrate_kbps: profile.audio_bitrate_kbps,
            opus: false,
            noise_suppression: self.config.audio.mic_noise_suppression,
            noise_gate_db: self.config.audio.mic_noise_gate_db,
        };
        let audio_streams = match audio::start_mixer(mixer_cfg, controls.clone(), self.tx.clone(), stop.clone(), self.epoch) {
            Ok(s) => s,
            Err(e) => {
                self.fail(format!("Audio encoder: {e}"));
                Vec::new()
            }
        };
        match self.backend {
            Backend::Simulated => {
                let queues: Vec<_> = [Track::Game, Track::Mic, Track::Comms]
                    .into_iter()
                    .map(|t| {
                        let q = audio::SourceQueue::new(t);
                        controls.add(q.clone());
                        q
                    })
                    .collect();
                audio::tone::run(queues, stop.clone());
            }
            Backend::Portal => {
                #[cfg(target_os = "linux")]
                {
                    let a = &self.config.audio;
                    let routing = audio::pipewire_capture::AudioRouting {
                        isolate: a.mode == AudioMode::AppIsolation,
                        game_apps: a.game_apps.clone(),
                        comms_apps: a.comms_apps.clone(),
                        comms_enabled: a.comms_enabled,
                        mic_enabled: a.mic_enabled,
                        mic_device: a.mic_device.clone(),
                    };
                    audio::pipewire_capture::run(routing, controls.clone(), stop.clone());
                }
            }
        }

        // Video: source -> bounded channel -> paced encoder thread.
        let (frame_tx, frame_rx) = mpsc::sync_channel::<RawVideoFrame>(3);
        let sink = FrameSink { frames: frame_tx, events: self.tx.clone(), stop: stop.clone() };
        match self.backend {
            Backend::Simulated => source::pattern::run(sink, profile.width, profile.height, profile.fps, self.epoch),
            Backend::Portal => {
                #[cfg(target_os = "linux")]
                source::portal::run(
                    sink,
                    source::portal::PortalOptions {
                        restore_token: self.config.capture.portal_restore_token.clone(),
                        show_cursor: true,
                        allow_windows: true,
                    },
                    self.epoch,
                );
            }
        }
        let want_snapshot = Arc::new(AtomicBool::new(self.pending_screenshot.is_some()));
        let preview = Arc::new(AtomicBool::new(self.metering));
        spawn_video_encoder(profile.clone(), frame_rx, self.tx.clone(), stop.clone(), want_snapshot.clone(), preview.clone(), self.epoch);

        self.pipeline = Some(Pipeline { stop, controls, audio_streams, video_stream: None, profile, want_snapshot, preview });
        self.emit(Event::Status(self.status()));
    }

    fn restart_detector(&mut self) {
        if let Some(s) = self.detector_stop.take() {
            s.store(true, Ordering::Relaxed);
        }
        if self.backend == Backend::Portal && self.config.games.detection_enabled {
            let stop = Arc::new(AtomicBool::new(false));
            crate::games::run(self.config.games.clone(), self.tx.clone(), stop.clone());
            self.detector_stop = Some(stop);
        }
    }

    fn on_game(&mut self, game: Option<crate::games::DetectedGame>) {
        let name = game.as_ref().map(|g| g.name.clone());
        if name == self.game {
            return;
        }
        self.game = name.clone();
        self.emit(Event::GameDetected(name));
        match game {
            Some(g) if g.action == GameAction::AutoRecord && self.recorder.is_none() => self.start_recording(true),
            None if self.recorder.as_ref().is_some_and(|r| r.auto) => self.stop_recording(),
            _ => {}
        }
        self.emit(Event::Status(self.status()));
    }

    fn wants_capture(&self) -> bool {
        self.replay_enabled || self.recorder.is_some() || self.config.games.default_action == GameAction::AutoRecord
    }

    fn fail(&mut self, msg: String) {
        tracing::error!("{msg}");
        self.error = Some(msg.clone());
        self.emit(Event::Error(msg));
    }

    fn streams(&self) -> Option<Vec<(u8, StreamInfo)>> {
        let p = self.pipeline.as_ref()?;
        let mut s = vec![(0u8, p.video_stream.clone()?)];
        s.extend(p.audio_streams.iter().cloned());
        Some(s)
    }

    fn run(&mut self, rx: Receiver<EngineMsg>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(EngineMsg::Cmd(Command::Shutdown)) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick();
        }
        if let Some(rec) = self.recorder.take() {
            self.finish_recording(rec);
        }
        self.pipeline = None;
        if let Some(s) = self.detector_stop.take() {
            s.store(true, Ordering::Relaxed);
        }
        if self.config.storage.cleanup.clear_temp_on_exit {
            let _ = std::fs::remove_dir_all(Config::cache_dir().join("buffer"));
        }
    }

    fn tick(&mut self) {
        if self.backend == Backend::Simulated {
            self.simulate_game();
        }
        if self.last_status.elapsed() >= Duration::from_millis(250) {
            self.last_status = Instant::now();
            self.emit(Event::Status(self.status()));
        }
    }

    fn handle(&mut self, msg: EngineMsg) {
        match msg {
            EngineMsg::Cmd(cmd) => {
                self.command(cmd);
                self.emit(Event::Status(self.status()));
            }
            EngineMsg::Packets(packets) => {
                for p in packets {
                    self.write_to_recorder(&p);
                    if self.replay_enabled {
                        self.ring.push(p);
                    }
                }
            }
            EngineMsg::Levels(l) => {
                if self.metering {
                    self.emit(Event::Levels(l));
                }
            }
            EngineMsg::VideoReady { info, encoder, size, notes } => {
                for n in notes {
                    tracing::info!("encoder fallback: {n}");
                }
                tracing::info!("encoding with {encoder} at {}x{}", size.0, size.1);
                self.encoder_name = encoder;
                if let Some(p) = self.pipeline.as_mut() {
                    p.video_stream = Some(info);
                }
            }
            EngineMsg::VideoFailed(e) => self.fail(format!("Video encoder: {e}")),
            EngineMsg::Snapshot(frame) => {
                if let Some((_kind, area)) = self.pending_screenshot.take() {
                    self.save_screenshot(&frame, area);
                }
            }
            EngineMsg::AreaPicked(kind, area) => {
                self.picking_area = false;
                if let Some(area) = area {
                    self.request_snapshot(kind, Some(area));
                }
            }
            EngineMsg::Game(g) => self.on_game(g),
            EngineMsg::Preview(p) => {
                if self.metering {
                    self.emit(Event::Preview(p));
                }
            }
            EngineMsg::Source(SourceEvent::RestoreToken(t)) => {
                self.config.capture.portal_restore_token = Some(t.clone());
                self.emit(Event::PortalToken(t));
            }
            EngineMsg::Source(SourceEvent::Failed(e)) => {
                self.fail(e);
                self.pipeline = None;
            }
            EngineMsg::Source(SourceEvent::Ended) => {
                self.fail("Screen sharing was stopped from the desktop. Turn the replay buffer back on to choose a screen again.".into());
                self.pipeline = None;
                self.replay_enabled = false;
            }
        }
    }

    fn command(&mut self, cmd: Command) {
        match cmd {
            Command::SaveClip => self.save_clip(),
            Command::StartRecording => self.start_recording(false),
            Command::StopRecording => self.stop_recording(),
            Command::ToggleRecording => match self.recorder {
                None => self.start_recording(false),
                Some(_) => self.stop_recording(),
            },
            Command::PauseRecording => self.pause(true),
            Command::ResumeRecording => self.pause(false),
            Command::TogglePause => {
                let paused = self.recorder.as_ref().is_some_and(|r| r.paused_at.is_some());
                self.pause(!paused)
            }
            Command::Screenshot(ScreenshotKind::Monitor) => self.request_snapshot(ScreenshotKind::Monitor, None),
            Command::Screenshot(kind) => self.pick_area(kind),
            Command::SetReplayEnabled(on) => {
                self.replay_enabled = on;
                if on && self.pipeline.is_none() {
                    self.restart_pipeline();
                } else if !on {
                    self.ring.clear();
                    if self.recorder.is_none() && self.backend == Backend::Portal {
                        self.pipeline = None; // stop capturing entirely
                    }
                }
            }
            Command::ToggleMic => {
                self.mic_muted = !self.mic_muted;
                if let Some(p) = &self.pipeline {
                    p.controls.mic_muted.store(self.mic_muted, Ordering::Relaxed);
                }
            }
            Command::SetMetering(on) => {
                self.metering = on;
                if let Some(p) = &self.pipeline {
                    p.controls.metering.store(on, Ordering::Relaxed);
                    p.preview.store(on, Ordering::Relaxed);
                }
            }
            Command::ApplyConfig(cfg) => {
                let old = std::mem::replace(&mut self.config, *cfg);
                // Keep the token we were handed even if the UI's copy is older.
                if self.config.capture.portal_restore_token.is_none() {
                    self.config.capture.portal_restore_token = old.capture.portal_restore_token.clone();
                }
                self.apply_ring_limits();
                if let Some(p) = &self.pipeline {
                    p.controls.set_mic_gain_db(self.config.audio.mic_gain_db);
                }
                if old.games != self.config.games {
                    self.restart_detector();
                }
                let needs_restart = self.profile() != self.pipeline.as_ref().map(|p| p.profile.clone()).unwrap_or_default()
                    || old.audio != self.config.audio;
                if self.config.audio.mic_enabled != old.audio.mic_enabled {
                    self.mic_muted = !self.config.audio.mic_enabled;
                }
                if needs_restart && self.pipeline.is_some() && self.recorder.is_none() {
                    self.restart_pipeline();
                }
            }
            Command::Shutdown => {}
        }
    }

    fn status(&self) -> EngineStatus {
        let profile = self.profile();
        let rec = self.recorder.as_ref();
        EngineStatus {
            backend: self.backend.label(),
            replay_enabled: self.replay_enabled,
            buffered: Duration::from_micros(self.ring.duration_us().max(0) as u64),
            buffer_target: Duration::from_secs(self.config.capture.replay_seconds as u64),
            buffer_bytes: self.ring.bytes(),
            buffer_disk_bytes: self.ring.disk_bytes(),
            recording: match rec {
                None => RecordingState::Idle,
                Some(r) if r.paused_at.is_some() => RecordingState::Paused,
                Some(_) => RecordingState::Recording,
            },
            recording_elapsed: rec.map(recording_elapsed).unwrap_or_default(),
            auto_session: rec.is_some_and(|r| r.auto),
            mic_muted: self.mic_muted,
            game: self.game.clone(),
            encoder: if self.encoder_name.is_empty() {
                if self.pipeline.is_some() { "Starting…".into() } else { "Idle".into() }
            } else {
                format!("{} ({})", self.encoder_name, profile.codec)
            },
            resolution: (profile.width, profile.height),
            fps: profile.fps,
        }
    }

    // ---- file naming ------------------------------------------------------

    fn output_path(&mut self, kind: CaptureKind, ext: &str) -> PathBuf {
        let storage = &self.config.storage;
        let dir = match kind {
            CaptureKind::Clip => &storage.clips_dir,
            CaptureKind::Session | CaptureKind::Recording => &storage.sessions_dir,
            CaptureKind::Screenshot => &storage.screenshots_dir,
        };
        let profile = self.profile();
        self.counter += 1;
        let ctx = TemplateContext {
            game: self.game.as_deref(),
            kind,
            when: chrono::Local::now(),
            width: profile.width,
            height: profile.height,
            fps: profile.fps,
            counter: self.counter,
        };
        let stem = template::render(&storage.filename_template, &ctx);
        let mut path = dir.join(format!("{stem}.{ext}"));
        let mut n = 2;
        while path.exists() {
            path = dir.join(format!("{stem} ({n}).{ext}"));
            n += 1;
        }
        path
    }

    fn container(&self) -> (Container, &'static str) {
        match self.config.capture.container {
            Container::Mkv => (Container::Mkv, "mkv"),
            Container::Mp4 => (Container::Mp4, "mp4"),
        }
    }

    // ---- clips ------------------------------------------------------------

    fn save_clip(&mut self) {
        if !self.replay_enabled || self.ring.is_empty() {
            self.emit(Event::Error("The replay buffer is off or still empty.".into()));
            return;
        }
        let Some(streams) = self.streams() else {
            self.emit(Event::Error("Capture is still starting; try again in a moment.".into()));
            return;
        };
        let want = self.config.capture.replay_seconds as i64 * 1_000_000;
        let packets = self.ring.snapshot(want);
        let duration = match (packets.first(), packets.last()) {
            (Some(a), Some(b)) => Duration::from_micros((b.pts_us - a.pts_us).max(0) as u64),
            _ => return,
        };
        let (container, ext) = self.container();
        let path = self.output_path(CaptureKind::Clip, ext);
        let events = self.events.clone();
        let convert = self.config.capture.auto_convert_mp4 && container == Container::Mkv;
        // Muxing a few hundred MB takes a moment; keep the engine responsive.
        std::thread::spawn(move || match mux::write_clip(&path, container, &streams, &packets) {
            Ok(()) => {
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if convert {
                    let _ = mux::remux(&path, &path.with_extension("mp4"), Container::Mp4);
                }
                let _ = events.send(Event::ClipSaved { path, duration, bytes });
            }
            Err(e) => {
                let _ = events.send(Event::Error(format!("Could not save clip: {e}")));
            }
        });
    }

    // ---- recording --------------------------------------------------------

    fn start_recording(&mut self, auto: bool) {
        if self.recorder.is_some() {
            return;
        }
        if self.pipeline.is_none() {
            self.restart_pipeline();
        }
        let Some(streams) = self.streams() else {
            self.emit(Event::Error("Capture is still starting; try again in a moment.".into()));
            return;
        };
        let (container, ext) = self.container();
        let kind = if auto { CaptureKind::Session } else { CaptureKind::Recording };
        let path = self.output_path(kind, ext);
        let mut muxer = match Muxer::create(&path, container, &streams) {
            Ok(m) => m,
            Err(e) => return self.fail(format!("Could not start recording: {e}")),
        };
        let mut wait_key = true;
        if self.config.capture.include_buffer_in_recordings && self.replay_enabled {
            for p in self.ring.snapshot(i64::MAX) {
                let _ = muxer.write(&p);
            }
            wait_key = false;
        }
        self.recorder = Some(Recorder {
            muxer,
            path,
            started: Instant::now(),
            paused_total: Duration::ZERO,
            paused_at: None,
            auto,
            wait_key,
            last_video_pts: None,
            resume_gap_from: None,
        });
    }

    fn write_to_recorder(&mut self, p: &Packet) {
        let Some(rec) = self.recorder.as_mut() else { return };
        if rec.paused_at.is_some() {
            return;
        }
        if rec.wait_key {
            if !(p.stream == 0 && p.keyframe) {
                return;
            }
            rec.wait_key = false;
            if let Some(from) = rec.resume_gap_from.take() {
                // Close the gap left by the pause.
                rec.muxer.offset_us -= (p.pts_us - from).max(0);
            }
        }
        if p.stream == 0 {
            rec.last_video_pts = Some(p.pts_us);
        }
        if let Err(e) = rec.muxer.write(p) {
            tracing::warn!("recording write failed: {e}");
        }
    }

    fn pause(&mut self, pause: bool) {
        let Some(rec) = self.recorder.as_mut() else { return };
        match (rec.paused_at, pause) {
            (None, true) => rec.paused_at = Some(Instant::now()),
            (Some(at), false) => {
                rec.paused_total += at.elapsed();
                rec.paused_at = None;
                rec.wait_key = true;
                // One frame after the last written frame.
                rec.resume_gap_from = rec.last_video_pts.map(|t| t + 1_000_000 / self.config.capture.profile().fps.max(1) as i64);
            }
            _ => {}
        }
    }

    fn stop_recording(&mut self) {
        if let Some(rec) = self.recorder.take() {
            self.finish_recording(rec);
        }
    }

    fn finish_recording(&mut self, rec: Recorder) {
        let duration = recording_elapsed(&rec);
        let (path, auto) = (rec.path.clone(), rec.auto);
        let started = rec.muxer.started();
        let res = rec.muxer.finish();
        if !started {
            let _ = std::fs::remove_file(&path);
            self.emit(Event::Error("The recording stopped before any video arrived, so nothing was saved.".into()));
            return;
        }
        match res {
            Ok(()) => {
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if self.config.capture.auto_convert_mp4 && self.config.capture.container == Container::Mkv {
                    let p = path.clone();
                    std::thread::spawn(move || {
                        let _ = mux::remux(&p, &p.with_extension("mp4"), Container::Mp4);
                    });
                }
                self.emit(Event::RecordingSaved { path, duration, bytes, auto_session: auto });
            }
            Err(e) => self.fail(format!("Could not finish recording: {e}")),
        }
    }

    // ---- screenshots ------------------------------------------------------

    fn request_snapshot(&mut self, kind: ScreenshotKind, area: Option<crate::area::Rect>) {
        if self.pipeline.is_none() {
            self.restart_pipeline();
        }
        // Use the next frame so the shot is current.
        self.pending_screenshot = Some((kind, area));
        if let Some(p) = &self.pipeline {
            p.want_snapshot.store(true, Ordering::Relaxed);
        }
    }

    /// Show the picker off the engine thread; the answer comes back as
    /// `EngineMsg::AreaPicked`.
    fn pick_area(&mut self, kind: ScreenshotKind) {
        if self.picking_area {
            return;
        }
        if matches!(self.backend, Backend::Simulated) {
            // No desktop to pick from: use the middle of the frame.
            let _ = self.tx.send(EngineMsg::AreaPicked(kind, Some(crate::area::Rect { x: 160.0, y: 90.0, w: 320.0, h: 180.0 })));
            self.picking_area = true;
            return;
        }
        self.picking_area = true;
        let tx = self.tx.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let picked = match kind {
                ScreenshotKind::Window => crate::area::pick_window(),
                _ => crate::area::pick_region(),
            };
            let area = match picked {
                Ok(crate::area::Pick::Area(r)) => {
                    // Let the picker's dimming leave the screen first.
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    Some(r)
                }
                Ok(crate::area::Pick::Cancelled) => None,
                Err(e) => {
                    let _ = events.send(Event::Error(e));
                    None
                }
            };
            let _ = tx.send(EngineMsg::AreaPicked(kind, area));
        });
    }

    fn save_screenshot(&mut self, frame: &RawVideoFrame, area: Option<crate::area::Rect>) {
        let fmt = self.config.capture.screenshot_format;
        let ext = match fmt {
            cinder_core::config::ImageFormat::Png => "png",
            cinder_core::config::ImageFormat::Webp => "webp",
            cinder_core::config::ImageFormat::Jpg => "jpg",
        };
        let path = self.output_path(CaptureKind::Screenshot, ext);
        let events = self.events.clone();
        let sim = matches!(self.backend, Backend::Simulated);
        let frame = match area {
            None => frame.clone(),
            Some(r) => {
                // The simulated frame is its own one-monitor layout.
                let monitors = if sim {
                    vec![crate::area::Monitor { layout: crate::area::Rect { x: 0.0, y: 0.0, w: frame.width as f64, h: frame.height as f64 } }]
                } else {
                    crate::area::monitors()
                };
                match crate::area::crop(frame, r, &monitors) {
                    Ok(f) => f,
                    Err(e) => {
                        self.emit(Event::Error(e));
                        frame.clone()
                    }
                }
            }
        };
        let clipboard = self.config.capture.screenshot_to_clipboard;
        std::thread::spawn(move || match crate::screenshot::save(&frame, &path, fmt) {
            Ok(png_for_clipboard) => {
                let copied = clipboard && crate::screenshot::copy_png_to_clipboard(&png_for_clipboard);
                let _ = events.send(Event::ScreenshotSaved { path, copied_to_clipboard: copied });
            }
            Err(e) => {
                let _ = events.send(Event::Error(format!("Could not save screenshot: {e}")));
            }
        });
    }

    // ---- simulated game sessions -------------------------------------------

    fn simulate_game(&mut self) {
        let t = self.epoch.elapsed().as_secs();
        let in_game = self.config.games.detection_enabled && (t % 90) >= 30 && (t % 90) < 70;
        let game = in_game.then(|| crate::games::DetectedGame {
            name: "Simulated Game".into(),
            action: self.config.games.default_action,
            process: "simulated".into(),
        });
        self.on_game(game);
    }
}

fn recording_elapsed(r: &Recorder) -> Duration {
    let paused_now = r.paused_at.map(|p| p.elapsed()).unwrap_or_default();
    r.started.elapsed().saturating_sub(r.paused_total + paused_now)
}

/// Encode at a constant frame rate: each tick takes the newest frame (or
/// repeats the last one if the compositor sent nothing new, which happens on
/// static screens) and encodes it with the tick's timestamp.
/// How often the live preview updates.
const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);

fn spawn_video_encoder(
    profile: EncoderProfile,
    frames: Receiver<RawVideoFrame>,
    tx: Sender<EngineMsg>,
    stop: Arc<AtomicBool>,
    want_snapshot: Arc<AtomicBool>,
    preview: Arc<AtomicBool>,
    epoch: Instant,
) {
    std::thread::Builder::new()
        .name("cinder-video-enc".into())
        .spawn(move || {
            let (mut enc, notes) = match VideoEncoder::open_best(&profile) {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx.send(EngineMsg::VideoFailed(e.to_string()));
                    return;
                }
            };
            let _ = tx.send(EngineMsg::VideoReady {
                info: enc.stream_info(),
                encoder: enc.name().to_string(),
                size: (profile.width, profile.height),
                notes,
            });
            let frame_us = 1_000_000 / profile.fps.max(1) as i64;
            let mut latest: Option<RawVideoFrame> = None;
            let mut last_preview = Instant::now() - Duration::from_secs(1);
            let mut next_tick_us = epoch.elapsed().as_micros() as i64;
            while !stop.load(Ordering::Relaxed) {
                let now_us = epoch.elapsed().as_micros() as i64;
                let wait = Duration::from_micros((next_tick_us - now_us).max(0) as u64);
                match frames.recv_timeout(wait) {
                    Ok(f) => {
                        latest = Some(f);
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                let Some(frame) = latest.as_mut() else {
                    next_tick_us += frame_us;
                    continue;
                };
                frame.pts_us = next_tick_us;
                match enc.encode(frame) {
                    Ok(packets) if !packets.is_empty() => {
                        if tx.send(EngineMsg::Packets(packets)).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("video encode: {e}"),
                }
                if want_snapshot.swap(false, Ordering::Relaxed) {
                    let _ = tx.send(EngineMsg::Snapshot(frame.clone()));
                }
                if preview.load(Ordering::Relaxed) && last_preview.elapsed() >= PREVIEW_INTERVAL {
                    last_preview = Instant::now();
                    let _ = tx.send(EngineMsg::Preview(crate::protocol::downscale_preview(frame, 640)));
                }
                next_tick_us += frame_us;
                // If we fell far behind (slow encoder), skip ahead instead of bursting.
                let now_us = epoch.elapsed().as_micros() as i64;
                if now_us - next_tick_us > frame_us * 4 {
                    next_tick_us = now_us;
                }
            }
            if let Ok(tail) = enc.flush() {
                let _ = tx.send(EngineMsg::Packets(tail));
            }
        })
        .expect("spawn encoder thread");
}

//! The engine thread: owns the screen-share session, the encoders, the
//! packet ring and the recorder, and turns UI commands into actions.
//!
//! Capture is built from four stages that start and stop independently:
//!
//! | Stage | Restarts when | Effect on the replay buffer |
//! | --- | --- | --- |
//! | Screen-share session (portal + PipeWire) | Never on settings changes; only when the share ends, the user picks another screen, or it has been paused for a long while | Kept |
//! | Video encoder | Video settings change (size, codec, bitrate…) | Cleared (old packets can't mix with the new stream) |
//! | Audio mixer and encoders | The set of tracks or the audio bitrate changes | Kept |
//! | Audio capture (PipeWire streams) | Routing changes (apps, mic device, mode) | Kept |
//!
//! Mic gain, mute, mono, noise suppression, the gate and the Master balance
//! apply live with no restart at all. So turning the microphone on, for
//! example, restarts only the audio side and never shows the desktop's
//! screen-share prompt again. The audio sync offset is applied when files
//! are written, so it needs no restart either.
//!
//! ## Capture gate
//!
//! Games-only capture and the app blocklist close a gate: while a blocked
//! app is in front, or (games-only) no game is in front, nothing reaches the
//! replay buffer or a recording. The screen share is paused and the video
//! encoder idles; the share and every stage stay open, so reopening is
//! instant. When the gate opens again, the next frame is a keyframe and the
//! timeline is closed up, so the buffer and recordings continue seamlessly
//! from where they stopped instead of losing footage to the gap.
//!
//! With either feature on, packets wait a moment ([`PRIVACY_DELAY_US`])
//! before they are committed. When the gate closes, whatever is still
//! waiting is thrown away, which covers the time it takes to notice the
//! change, so the first moments of a blocked app are not kept either.

use crate::audio::{self, MixerConfig, MixerControls, Track, TrackSpec};
use crate::live_preview::LivePreview;
use crate::media::mux::{self, Muxer};
use crate::media::video_enc::VideoEncoder;
use crate::media::{RawVideoFrame, StreamInfo};
use crate::games::FocusState;
use crate::protocol::{CaptureState, Command, EngineStatus, Event, PreviewSize, RecordingState, ScreenshotKind};
use crate::ring::{Packet, PacketRing};
use crate::source::{self, CaptureSession, Mailbox, SourceEvent};
use cinder_core::config::{Container, GameAction};
use cinder_core::preset::{EncoderBackend, EncoderProfile, HdrMode};
use cinder_core::template::{self, CaptureKind, TemplateContext};
use cinder_core::Config;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// A paused screen share is closed after this long, so a desktop that shows
/// a "sharing" indicator doesn't show it forever. Turning capture back on
/// reopens it with the saved restore token (normally with no prompt).
const SESSION_IDLE_RELEASE: Duration = Duration::from_secs(10 * 60);

/// How long packets wait before they are committed while games-only capture
/// or the blocklist is on. Longer than the watcher's 200 ms window check plus
/// scheduling, so a change is always noticed before its packets are kept.
pub const PRIVACY_DELAY_US: i64 = 450_000;

/// Why capture is paused, if it is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Gate {
    Open,
    /// A blocked app is in front (the matched blocklist entry).
    Blocked(String),
    /// Games-only: no game is running.
    NoGame,
    /// Games-only: the game is running but another window is in front.
    GameBehind,
}

impl Gate {
    fn reason(&self) -> Option<String> {
        match self {
            Gate::Open => None,
            Gate::Blocked(app) => Some(format!("Paused: \"{app}\" is on the never-record list")),
            Gate::NoGame => Some("Games only: waiting for a game".into()),
            Gate::GameBehind => Some("Games only: paused while the game is in the background".into()),
        }
    }
}

/// Packets after the gate reopens wait for this.
#[derive(Debug, Clone, Copy)]
struct Resume {
    /// Where the timeline stopped (one frame after the last kept video
    /// packet, in capture time), so the gap can be closed.
    from: Option<i64>,
}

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

/// Which stage instance produced some packets. Packets from a stage that
/// has since been replaced are dropped, so a restart can never mix two
/// encoders' output in one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Producer {
    Video(u64),
    Audio(u64),
}

/// Everything that arrives at the engine thread.
pub enum EngineMsg {
    Cmd(Command),
    Packets(Producer, Vec<Packet>),
    Levels(crate::protocol::TrackLevels),
    Playing(Vec<crate::protocol::PlayingApp>),
    VideoReady { generation: u64, info: StreamInfo, encoder: String, size: (u32, u32), notes: Vec<String> },
    VideoFailed(u64, String),
    /// What is in front changed (games-only capture and the blocklist).
    Focus(FocusState),
    Preview(Arc<crate::media::frame::VideoFrame>),
    Source(u64, SourceEvent),
    Game(Option<crate::games::DetectedGame>),
    /// Every running game, for the Game audio track.
    Games(Vec<crate::games::RunningGame>),
    /// The person finished picking a screenshot area (None: cancelled).
    AreaPicked(ScreenshotKind, Option<crate::area::Rect>),
}

/// The session's mailbox, swapped when the session is replaced, so the
/// encoder keeps running across a change of screen.
type FrameSource = Arc<Mutex<Option<Arc<Mailbox>>>>;

struct VideoStage {
    generation: u64,
    stop: Arc<AtomicBool>,
    profile: EncoderProfile,
    stream: Option<StreamInfo>,
}

impl Drop for VideoStage {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct MixerStage {
    generation: u64,
    stop: Arc<AtomicBool>,
    cfg: MixerConfig,
    streams: Vec<(u8, StreamInfo)>,
}

impl Drop for MixerStage {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct AudioInput {
    stop: Arc<AtomicBool>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    routing: Option<audio::pipewire_capture::AudioRouting>,
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingShot {
    kind: ScreenshotKind,
    area: Option<crate::area::Rect>,
    /// Take the first frame newer than this.
    after_seq: u64,
    asked: Instant,
}

struct Recorder {
    muxer: Muxer,
    /// The finished file's name; it is written as its `.part` until then.
    path: PathBuf,
    /// The recovery note, removed once the file is finished.
    ticket: crate::recovery::Ticket,
    started: Instant,
    paused_total: Duration,
    paused_at: Option<Instant>,
    auto: bool,
    /// Waiting for a video keyframe before writing (start or after resume).
    wait_key: bool,
    last_video_pts: Option<i64>,
    resume_gap_from: Option<i64>,
    /// Time held by the capture gate (it leaves no gap in the file, so it
    /// doesn't count towards the length shown either).
    held_since: Option<Instant>,
    held_total: Duration,
    /// The game when the recording started (it names the file and folder).
    game: Option<String>,
}

pub struct Engine {
    config: Config,
    backend: Backend,
    events: UnboundedSender<Event>,
    tx: Sender<EngineMsg>,
    epoch: Instant,
    /// The wall-clock time of `epoch`.
    epoch_wall: std::time::SystemTime,
    ring: PacketRing,

    session: Option<CaptureSession>,
    session_gen: u64,
    capture_state: CaptureState,
    frame_source: FrameSource,
    video: Option<VideoStage>,
    mixer: Option<MixerStage>,
    audio_in: Option<AudioInput>,
    stage_gen: u64,
    /// Shared by the mixer and the audio capture, so either can restart
    /// alone.
    controls: Arc<MixerControls>,
    preview: LivePreview,
    preview_size: Option<PreviewSize>,

    recorder: Option<Recorder>,
    /// A recording asked for while the encoder was still starting.
    pending_record: Option<bool>,
    /// Settings that change the file's streams wait for a recording to end.
    deferred_video: bool,
    deferred_audio: bool,
    /// What the shared screen is called ("OMEN 27q · DP-2").
    screen_name: Option<String>,
    screen_size: Option<(u32, u32)>,
    replay_enabled: bool,
    mic_muted: bool,
    metering: bool,
    game: Option<String>,
    encoder_name: String,
    pending_screenshot: Option<PendingShot>,
    picking_area: bool,
    counter: u32,
    last_status: Instant,
    /// Refreshed with each periodic status.
    app_memory: u64,
    error: Option<String>,
    detector_stop: Option<Arc<AtomicBool>>,
    /// What the watcher started with, to restart it only when that changes.
    watch: Option<crate::games::Watch>,

    focus: FocusState,
    gate: Gate,
    /// Tells the video encoder to idle while the gate is closed.
    gated: Arc<AtomicBool>,
    /// Set while waiting for the first keyframe after the gate reopened.
    resume: Option<Resume>,
    /// Audio from before the keyframe that reopened the gate is dropped.
    audio_floor_us: i64,
    /// Subtracted from every committed timestamp: the total time the gate
    /// was closed, so the buffer and recordings have no gaps.
    ts_shift_us: i64,
    /// Timestamp (after `ts_shift_us`) of the last video packet committed.
    last_video_us: Option<i64>,
    /// Packets waiting out the privacy delay, with their capture times.
    delayed: VecDeque<(i64, Packet)>,
}

/// Whether the engine thread is running.
static RUNNING: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());

/// Wait until the engine thread has finished (or `timeout`). True if it has.
pub fn wait_until_stopped(timeout: Duration) -> bool {
    let running = RUNNING.0.lock().unwrap_or_else(|e| e.into_inner());
    let (running, _) = RUNNING.1.wait_timeout_while(running, timeout, |r| *r).unwrap_or_else(|e| e.into_inner());
    !*running
}

pub fn start(config: Config, backend: Backend, events: UnboundedSender<Event>) -> Sender<EngineMsg> {
    let (tx, rx) = mpsc::channel();
    let tx2 = tx.clone();
    *RUNNING.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    std::thread::Builder::new()
        .name("cinder-engine".into())
        .spawn(move || {
            // Marks the engine stopped however the thread ends.
            struct Stopped;
            impl Drop for Stopped {
                fn drop(&mut self) {
                    *RUNNING.0.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    RUNNING.1.notify_all();
                }
            }
            let _stopped = Stopped;
            crate::media::init();
            let mut e = Engine::new(config, backend, events, tx2);
            e.restart_detector();
            e.sync_pipeline();
            e.run(rx);
        })
        .expect("spawn engine thread");
    tx
}

impl Engine {
    fn new(config: Config, backend: Backend, events: UnboundedSender<Event>, tx: Sender<EngineMsg>) -> Self {
        crate::media::video_enc::set_vaapi_device(config.capture.gpu_device.clone());
        let controls = MixerControls::new(!config.audio.mic_enabled, config.audio.mic_gain_db);
        controls.apply(&config.audio);
        let mut e = Self {
            replay_enabled: config.capture.replay_enabled,
            mic_muted: !config.audio.mic_enabled,
            preview: LivePreview::start(tx.clone()),
            config,
            backend,
            events,
            tx,
            epoch: Instant::now(),
            epoch_wall: std::time::SystemTime::now(),
            ring: PacketRing::new(0, u64::MAX),
            session: None,
            session_gen: 0,
            capture_state: CaptureState::Off,
            frame_source: Arc::new(Mutex::new(None)),
            video: None,
            mixer: None,
            audio_in: None,
            stage_gen: 0,
            controls,
            preview_size: None,
            recorder: None,
            pending_record: None,
            deferred_video: false,
            deferred_audio: false,
            screen_name: None,
            screen_size: None,
            metering: true,
            game: None,
            encoder_name: String::new(),
            pending_screenshot: None,
            picking_area: false,
            counter: 0,
            last_status: Instant::now(),
            app_memory: 0,
            error: None,
            detector_stop: None,
            watch: None,
            focus: FocusState::default(),
            gate: Gate::Open,
            gated: Arc::new(AtomicBool::new(false)),
            resume: None,
            audio_floor_us: i64::MIN,
            ts_shift_us: 0,
            last_video_us: None,
            delayed: VecDeque::new(),
        };
        e.apply_ring_limits();
        e.gate = e.compute_gate();
        e.gated.store(e.gate != Gate::Open, Ordering::Relaxed);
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
            // Each simulated engine has its own, so that tests stay clear of
            // each other and of a real Cinder's footage.
            let dir = Config::cache_dir().join(match self.backend {
                Backend::Simulated => format!("replay-sim-{}-{:?}", std::process::id(), std::thread::current().id()),
                _ => "replay".into(),
            });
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

    /// The track layout: Master, Game, Mic, then one track per listed app.
    fn audio_tracks(&self) -> Vec<TrackSpec> {
        let a = &self.config.audio;
        let mut t = Vec::new();
        if a.master_enabled {
            t.push(TrackSpec::new(Track::Master, "Master"));
        }
        t.push(TrackSpec::new(Track::Game, "Game"));
        if a.mic_enabled {
            t.push(TrackSpec::new(Track::Mic, "Mic"));
        }
        for (i, app) in a.app_track_list().iter().enumerate() {
            let title = a.track_name(app).map(str::to_string).unwrap_or_else(|| crate::games::app_display_name(app));
            t.push(TrackSpec::new(Track::App(i as u8), title));
        }
        t
    }

    fn mixer_config(&self) -> MixerConfig {
        MixerConfig { tracks: self.audio_tracks(), bitrate_kbps: self.profile().audio_bitrate_kbps, opus: false }
    }

    #[cfg(target_os = "linux")]
    fn routing(&self) -> Option<audio::pipewire_capture::AudioRouting> {
        if self.backend != Backend::Portal {
            return None;
        }
        let a = &self.config.audio;
        Some(audio::pipewire_capture::AudioRouting {
            app_tracks: a.app_track_list(),
            app_titles: a.app_track_list().iter().map(|e| a.track_name(e).map(str::to_string).unwrap_or_else(|| crate::games::app_display_name(e))).collect(),
            blocked_apps: self.config.capture.blocked(),
            mic_enabled: a.mic_enabled,
            mic_device: a.mic_device.clone().filter(|d| !d.trim().is_empty()),
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn routing(&self) -> Option<audio::pipewire_capture::AudioRouting> {
        None
    }

    // ---- stages ---------------------------------------------------------

    /// Encoding is wanted: the replay buffer, a recording, or auto-recording.
    fn wants_encode(&self) -> bool {
        self.replay_enabled || self.recorder.is_some() || self.pending_record.is_some() || self.config.games.default_action == GameAction::AutoRecord
    }

    /// Frames are wanted at all (encoding, or a screenshot).
    fn wants_frames(&self) -> bool {
        self.wants_encode() || self.pending_screenshot.is_some()
    }

    /// Frames must flow right now: encoding with the gate open, or a
    /// screenshot. While the gate is closed the share stays open but sends
    /// nothing.
    fn frames_flowing(&self) -> bool {
        (self.wants_encode() && self.gate == Gate::Open) || self.pending_screenshot.is_some()
    }

    /// Bring every stage in line with what is wanted right now. Cheap to
    /// call often: it only starts what is missing and stops what is unused.
    /// Frames shared on the GPU go straight to the VAAPI encoder, so they
    /// are only asked for while it is the one encoding, at 8-bit SDR BT.709
    /// (what the GPU conversion makes). Set `CINDER_NO_GPU_CAPTURE` to always
    /// copy frames to memory instead.
    fn sync_gpu(&mut self) {
        let p = self.profile();
        let ready = self.video.as_ref().is_some_and(|v| v.stream.is_some());
        let ok = self.backend == Backend::Portal
            && ready
            && self.encoder_name.contains("vaapi")
            && p.bit_depth == 8
            && p.effective_hdr() == HdrMode::Off
            && p.color_space == cinder_core::preset::ColorSpace::Bt709
            && self.config.capture.gpu_capture
            && std::env::var_os("CINDER_NO_GPU_CAPTURE").is_none();
        let target = ok.then(|| crate::source::GpuTarget {
            width: p.width,
            height: p.height,
            full_range: p.color_range == cinder_core::preset::ColorRange::Full,
        });
        if let Some(s) = self.session.as_ref() {
            s.set_gpu(target);
        }
    }

    fn sync_pipeline(&mut self) {
        self.sync_gpu();
        let ten_bit = self.profile().bit_depth == 10;
        if self.wants_frames() {
            if self.session.is_none() {
                self.open_session();
            }
            let flowing = self.frames_flowing();
            let fps = self.profile().fps;
            if let Some(s) = self.session.as_mut() {
                s.set_prefer_10bit(ten_bit);
                s.set_max_fps(fps);
                s.set_active(flowing);
            }
        } else if let Some(s) = self.session.as_mut() {
            // Keep the share open but stop the frames: resuming needs no prompt.
            s.set_active(false);
        }

        if self.wants_encode() && self.session.is_some() {
            if self.video.is_none() {
                self.start_video();
            }
            if self.mixer.is_none() {
                self.start_mixer();
            }
            if self.audio_in.is_none() {
                self.start_audio_input();
            }
        } else {
            if self.video.take().is_some() {
                self.encoder_name.clear();
            }
            self.mixer = None;
            self.audio_in = None;
            if self.recorder.is_none() {
                self.ring.clear();
            }
        }
        self.update_capture_state();
        self.emit(Event::Status(self.status()));
    }

    fn update_capture_state(&mut self) {
        self.capture_state = match &self.session {
            None => CaptureState::Off,
            Some(s) if !s.is_active() => CaptureState::Paused,
            Some(_) if self.capture_state == CaptureState::Live || self.capture_state == CaptureState::Paused => CaptureState::Live,
            Some(_) => CaptureState::Starting,
        };
    }

    fn open_session(&mut self) {
        self.session_gen += 1;
        let (session, sink) = CaptureSession::new(self.tx.clone(), self.session_gen);
        let profile = self.profile();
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
        session.set_prefer_10bit(profile.bit_depth == 10);
        session.set_max_fps(profile.fps);
        *self.frame_source.lock().expect("frame source poisoned") = Some(session.mailbox.clone());
        self.preview.set_source(Some(session.mailbox.clone()));
        self.session = Some(session);
        self.capture_state = CaptureState::Starting;
    }

    /// End the share (and everything fed by it).
    fn close_session(&mut self) {
        if let Some(rec) = self.recorder.take() {
            self.finish_recording(rec);
        }
        self.pending_record = None;
        self.video = None;
        self.mixer = None;
        self.audio_in = None;
        self.encoder_name.clear();
        self.ring.clear();
        self.session = None;
        *self.frame_source.lock().expect("frame source poisoned") = None;
        self.preview.set_source(None);
        self.capture_state = CaptureState::Off;
    }

    fn start_video(&mut self) {
        self.stage_gen += 1;
        let stop = Arc::new(AtomicBool::new(false));
        let profile = self.profile();
        spawn_video_encoder(profile.clone(), self.frame_source.clone(), self.tx.clone(), stop.clone(), self.gated.clone(), self.epoch, self.stage_gen);
        self.video = Some(VideoStage { generation: self.stage_gen, stop, profile, stream: None });
    }

    fn start_mixer(&mut self) {
        self.stage_gen += 1;
        let stop = Arc::new(AtomicBool::new(false));
        let cfg = self.mixer_config();
        self.controls.metering.store(self.metering, Ordering::Relaxed);
        match audio::start_mixer(cfg.clone(), self.controls.clone(), self.tx.clone(), stop.clone(), self.epoch, self.stage_gen) {
            Ok(streams) => self.mixer = Some(MixerStage { generation: self.stage_gen, stop, cfg, streams }),
            Err(e) => self.fail(format!("Audio encoder: {e}")),
        }
    }

    fn start_audio_input(&mut self) {
        let stop = Arc::new(AtomicBool::new(false));
        let routing = self.routing();
        match self.backend {
            Backend::Simulated => {
                self.controls.clear_sources();
                let a = &self.config.audio;
                let mut tracks = vec![Track::Game];
                if a.mic_enabled {
                    tracks.push(Track::Mic);
                }
                tracks.extend((0..a.app_track_list().len()).map(|i| Track::App(i as u8)));
                let queues: Vec<_> = tracks
                    .into_iter()
                    .map(|t| {
                        let q = audio::SourceQueue::new(t);
                        self.controls.add(q.clone());
                        q
                    })
                    .collect();
                audio::tone::run(queues, stop.clone());
            }
            Backend::Portal => {
                #[cfg(target_os = "linux")]
                if let Some(r) = routing.clone() {
                    audio::pipewire_capture::run(r, self.controls.clone(), stop.clone());
                }
            }
        }
        self.audio_in = Some(AudioInput { stop, routing });
    }

    /// Video settings that need a new encoder (everything but the audio
    /// bitrate, which belongs to the mixer).
    fn same_video(a: &EncoderProfile, b: &EncoderProfile) -> bool {
        EncoderProfile { audio_bitrate_kbps: 0, ..a.clone() } == EncoderProfile { audio_bitrate_kbps: 0, ..b.clone() }
    }

    /// Apply restarts that had to wait for a recording to finish.
    fn apply_deferred(&mut self) {
        if self.recorder.is_some() {
            return;
        }
        if std::mem::take(&mut self.deferred_video) {
            self.video = None;
            self.ring.clear();
        }
        if std::mem::take(&mut self.deferred_audio) {
            self.mixer = None;
            self.audio_in = None;
        }
    }

    /// What the game / focus watcher needs to look for.
    fn watch(&self) -> Option<crate::games::Watch> {
        let c = &self.config;
        let blocked = c.capture.blocked();
        let detect_games = c.games.detection_enabled || c.capture.games_only;
        // Always watching on a real desktop: the Game audio track needs to
        // know which games are running.
        if self.backend != Backend::Portal {
            return None;
        }
        Some(crate::games::Watch { games: c.games.clone(), detect_games, fast: c.capture.games_only || !blocked.is_empty(), blocked, audio_games: true })
    }

    /// (Re)start the watcher if what it watches for changed.
    fn restart_detector(&mut self) {
        let want = self.watch();
        if want == self.watch && (want.is_none() || self.detector_stop.is_some()) {
            return;
        }
        if let Some(s) = self.detector_stop.take() {
            s.store(true, Ordering::Relaxed);
        }
        self.watch = want.clone();
        if let Some(w) = want {
            let stop = Arc::new(AtomicBool::new(false));
            crate::games::run(w, self.tx.clone(), stop.clone());
            self.detector_stop = Some(stop);
        } else {
            // Nothing watches any more: forget what was in front.
            self.focus = FocusState::default();
        }
    }

    // ---- capture gate ----------------------------------------------------------

    fn compute_gate(&self) -> Gate {
        if let Some(app) = &self.focus.blocked {
            return Gate::Blocked(app.clone());
        }
        if self.config.capture.games_only {
            return match (&self.game, self.focus.game_in_front) {
                (None, _) => Gate::NoGame,
                (Some(_), Some(false)) => Gate::GameBehind,
                // In front, or the desktop doesn't say: a running game counts.
                _ => Gate::Open,
            };
        }
        Gate::Open
    }

    /// The delay only matters when the gate can close.
    fn privacy_delay(&self) -> bool {
        self.config.capture.games_only || !self.config.capture.blocked_apps.iter().all(|a| a.trim().is_empty())
    }

    /// Re-evaluate the gate after anything it depends on changed.
    fn update_gate(&mut self) {
        let gate = self.compute_gate();
        if gate == self.gate {
            return;
        }
        let was_open = self.gate == Gate::Open;
        match &gate {
            Gate::Open => tracing::info!("capture resumed"),
            g => tracing::info!("capture paused: {}", g.reason().unwrap_or_default()),
        }
        self.gate = gate;
        let open = self.gate == Gate::Open;
        self.gated.store(!open, Ordering::Relaxed);
        if let Some(rec) = self.recorder.as_mut() {
            match (rec.held_since, open) {
                (None, false) => rec.held_since = Some(Instant::now()),
                (Some(at), true) => {
                    rec.held_total += at.elapsed();
                    rec.held_since = None;
                }
                _ => {}
            }
        }
        if was_open && !open {
            // Whatever is still waiting may already show what the gate is
            // for; it is not kept.
            let dropped = self.delayed.len();
            self.delayed.clear();
            if dropped > 0 {
                tracing::debug!("dropped {dropped} packets from just before the pause");
            }
            if matches!(self.gate, Gate::Blocked(_)) {
                // A screenshot asked for just now must not catch the app.
                if self.pending_screenshot.take().is_some() {
                    self.emit(Event::Error("The screenshot was cancelled: an app on your never-record list came to the front.".into()));
                }
            }
        } else if !was_open && open {
            let frame_us = 1_000_000 / self.profile().fps.max(1) as i64;
            // Back in capture time: where the kept picture stopped.
            self.resume = Some(Resume { from: self.last_video_us.map(|t| t + self.ts_shift_us + frame_us) });
        }
        self.sync_pipeline();
    }

    /// One packet from an encoder: through the gate, closed up after a
    /// pause, then (after the privacy delay, when it applies) into the
    /// buffer and the recording.
    fn accept(&mut self, mut p: Packet) {
        if self.gate != Gate::Open {
            return;
        }
        let original = p.pts_us;
        if let Some(resume) = self.resume {
            if p.stream != PacketRing::VIDEO_STREAM || !p.keyframe {
                return; // wait for the keyframe that restarts the picture
            }
            if let Some(from) = resume.from {
                self.ts_shift_us += (p.pts_us - from).max(0);
            }
            self.audio_floor_us = p.pts_us;
            self.resume = None;
        }
        if p.stream != PacketRing::VIDEO_STREAM && original < self.audio_floor_us {
            return;
        }
        p.pts_us -= self.ts_shift_us;
        p.dts_us -= self.ts_shift_us;
        if self.privacy_delay() {
            self.delayed.push_back((original, p));
        } else {
            self.commit(p);
        }
    }

    fn commit(&mut self, p: Packet) {
        if p.stream == PacketRing::VIDEO_STREAM {
            self.last_video_us = Some(p.pts_us);
        }
        self.write_to_recorder(&p);
        if self.replay_enabled {
            self.ring.push(p);
        }
    }

    /// Commit delayed packets that have waited long enough (or all of them).
    fn drain_delayed(&mut self, all: bool) {
        let now = self.epoch.elapsed().as_micros() as i64;
        while let Some((t, _)) = self.delayed.front() {
            if !all && *t > now - PRIVACY_DELAY_US {
                break;
            }
            let (_, p) = self.delayed.pop_front().expect("front exists");
            self.commit(p);
        }
    }

    fn on_game(&mut self, game: Option<crate::games::DetectedGame>) {
        let name = game.as_ref().map(|g| g.name.clone());
        if name == self.game {
            return;
        }
        self.game = name.clone();
        self.emit(Event::GameDetected(name));
        self.update_gate();
        match game {
            Some(g) if g.action == GameAction::AutoRecord && self.recorder.is_none() => self.start_recording(true),
            None if self.recorder.as_ref().is_some_and(|r| r.auto) => self.stop_recording(),
            _ => {}
        }
        self.emit(Event::Status(self.status()));
    }

    fn fail(&mut self, msg: String) {
        tracing::error!("{msg}");
        self.error = Some(msg.clone());
        self.emit(Event::Error(msg));
    }

    fn streams(&self) -> Option<Vec<(u8, StreamInfo)>> {
        let mut s = vec![(0u8, self.video.as_ref()?.stream.clone()?)];
        if let Some(m) = &self.mixer {
            s.extend(m.streams.iter().cloned());
        }
        Some(s)
    }

    fn run(&mut self, rx: Receiver<EngineMsg>) {
        loop {
            // Poll quickly while a screenshot waits for its frame.
            let wait = if self.pending_screenshot.is_some() { Duration::from_millis(10) } else { Duration::from_millis(250) };
            match rx.recv_timeout(wait) {
                Ok(EngineMsg::Cmd(Command::Shutdown)) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick();
        }
        self.drain_delayed(true);
        if let Some(rec) = self.recorder.take() {
            self.finish_recording(rec);
        }
        self.close_session();
        if let Some(s) = self.detector_stop.take() {
            s.store(true, Ordering::Relaxed);
        }
        if self.config.storage.cleanup.clear_temp_on_exit {
            // Its own files only: the folder may be shared.
            self.ring.set_spill(None, 0);
        }
    }

    fn tick(&mut self) {
        if self.backend == Backend::Simulated {
            self.simulate_game();
        }
        self.drain_delayed(false);
        self.poll_screenshot();
        if self.session.as_ref().and_then(|s| s.idle_for()).is_some_and(|d| d >= SESSION_IDLE_RELEASE) {
            tracing::info!("closing the paused screen share after {} minutes unused", SESSION_IDLE_RELEASE.as_secs() / 60);
            self.close_session();
            self.emit(Event::Status(self.status()));
        }
        if self.last_status.elapsed() >= Duration::from_millis(250) {
            self.last_status = Instant::now();
            self.app_memory = crate::protocol::process_memory();
            self.emit(Event::Status(self.status()));
        }
    }

    fn handle(&mut self, msg: EngineMsg) {
        match msg {
            EngineMsg::Cmd(cmd) => {
                self.command(cmd);
                self.emit(Event::Status(self.status()));
            }
            EngineMsg::Packets(from, packets) => {
                let current = match from {
                    Producer::Video(g) => self.video.as_ref().is_some_and(|v| v.generation == g && v.stream.is_some()),
                    Producer::Audio(g) => self.mixer.as_ref().is_some_and(|m| m.generation == g),
                };
                if !current {
                    return;
                }
                for p in packets {
                    self.accept(p);
                }
                self.drain_delayed(false);
            }
            EngineMsg::Focus(f) => {
                self.focus = f;
                self.update_gate();
            }
            EngineMsg::Levels(l) => {
                if self.metering {
                    self.emit(Event::Levels(l));
                }
            }
            EngineMsg::Playing(apps) => self.emit(Event::Playing(apps)),
            EngineMsg::VideoReady { generation, info, encoder, size, notes } => {
                let Some(v) = self.video.as_mut().filter(|v| v.generation == generation) else { return };
                for n in notes {
                    tracing::info!("encoder fallback: {n}");
                }
                tracing::info!("encoding with {encoder} at {}x{}", size.0, size.1);
                v.stream = Some(info);
                self.encoder_name = encoder;
                self.sync_gpu();
                if let Some(auto) = self.pending_record.take() {
                    self.start_recording(auto);
                }
            }
            EngineMsg::VideoFailed(generation, e) => {
                if self.video.as_ref().is_some_and(|v| v.generation == generation) {
                    self.fail(format!("Video encoder: {e}"));
                }
            }
            EngineMsg::AreaPicked(kind, area) => {
                self.picking_area = false;
                if let Some(area) = area {
                    self.request_snapshot(kind, Some(area));
                }
            }
            // (An old watcher may still say so just after it was excluded.)
            EngineMsg::Game(g) => self.on_game(g.filter(|g| !self.config.games.excludes(&g.name))),
            EngineMsg::Games(g) => self.controls.set_games(g),
            EngineMsg::Preview(p) => {
                if self.preview_size.is_some() {
                    self.emit(Event::Preview(p));
                }
            }
            EngineMsg::Source(generation, e) => {
                if generation != self.session_gen || self.session.is_none() {
                    return; // from a session that was already replaced
                }
                self.on_source(e);
            }
        }
    }

    fn on_source(&mut self, e: SourceEvent) {
        match e {
            SourceEvent::RestoreToken(t) => {
                self.config.capture.portal_restore_token = Some(t.clone());
                self.emit(Event::PortalToken(Some(t)));
            }
            SourceEvent::Started(size) => {
                self.screen_name = crate::displays::shared_label(size);
                self.screen_size = size.filter(|(w, h)| *w > 0 && *h > 0).map(|(w, h)| (w as u32, h as u32));
                self.error = None;
                self.update_capture_state();
                if self.session.as_ref().is_some_and(|s| s.is_active()) {
                    self.capture_state = CaptureState::Live;
                }
            }
            SourceEvent::Failed(msg) => {
                self.fail(msg);
                self.end_capture();
            }
            SourceEvent::Ended => {
                self.fail("Screen sharing was stopped from the desktop. Turn the replay buffer back on to choose a screen again.".into());
                self.end_capture();
            }
        }
        self.emit(Event::Status(self.status()));
    }

    /// The share is gone (refused, failed or stopped from the desktop):
    /// stop asking for it until the user turns capture back on.
    fn end_capture(&mut self) {
        self.close_session();
        self.replay_enabled = false;
        self.pending_screenshot = None;
    }

    fn command(&mut self, cmd: Command) {
        match cmd {
            Command::SaveClip => self.save_clip(None),
            Command::SaveClipFor(secs) => self.save_clip(Some(secs)),
            Command::StartRecording => self.start_recording(false),
            Command::StopRecording => self.stop_recording(),
            Command::ToggleRecording => match (&self.recorder, self.pending_record) {
                (None, None) => self.start_recording(false),
                _ => self.stop_recording(),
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
                self.config.capture.replay_enabled = on;
                if !on {
                    self.ring.clear();
                }
                self.sync_pipeline();
            }
            Command::ToggleMic => {
                self.mic_muted = !self.mic_muted;
                self.controls.mic_muted.store(self.mic_muted, Ordering::Relaxed);
            }
            Command::SetMetering(on) => {
                self.metering = on;
                self.controls.metering.store(on, Ordering::Relaxed);
            }
            Command::SetPreview(size) => {
                self.preview_size = size;
                self.preview.set_size(size);
            }
            Command::ReselectSource if self.recorder.is_some() => {
                self.emit(Event::Error("Stop the recording before choosing a different screen.".into()));
            }
            Command::ReselectSource => {
                // Forget the remembered screen so the desktop asks again,
                // then open a fresh share straight away (it pauses again
                // after the choice if nothing needs frames yet).
                self.config.capture.portal_restore_token = None;
                self.emit(Event::PortalToken(None));
                self.close_session();
                self.open_session();
                self.sync_pipeline();
            }
            Command::ApplyConfig(cfg) => self.apply_config(*cfg),
            Command::Shutdown => {}
        }
    }

    fn apply_config(&mut self, cfg: Config) {
        crate::media::video_enc::set_vaapi_device(cfg.capture.gpu_device.clone());
        let old = std::mem::replace(&mut self.config, cfg);
        // The engine is the one that receives new restore tokens, so its
        // copy wins over a possibly older one from the UI. (Tokens are
        // single use: a stale one would bring the share prompt back.)
        if old.capture.portal_restore_token.is_some() {
            self.config.capture.portal_restore_token = old.capture.portal_restore_token.clone();
        }
        self.apply_ring_limits();

        // Live settings: no restart of anything.
        let a = &self.config.audio;
        self.controls.apply(a);
        if a.mic_enabled != old.audio.mic_enabled {
            self.mic_muted = !a.mic_enabled;
            self.controls.mic_muted.store(self.mic_muted, Ordering::Relaxed);
        }
        if self.config.capture.replay_enabled != old.capture.replay_enabled {
            self.replay_enabled = self.config.capture.replay_enabled;
            if !self.replay_enabled {
                self.ring.clear();
            }
        }
        self.restart_detector();
        if self.game.as_ref().is_some_and(|g| self.config.games.excludes(g) || !self.config.games.detection_enabled) {
            self.on_game(None);
        }
        if !self.privacy_delay() {
            self.drain_delayed(true);
        }
        self.update_gate();

        // Stage restarts, each only when its own inputs changed.
        let new_profile = self.profile();
        let video_changed = self.video.as_ref().is_some_and(|v| !Self::same_video(&v.profile, &new_profile));
        let mixer_changed = self.mixer.as_ref().is_some_and(|m| m.cfg != self.mixer_config());
        let routing_changed = self.audio_in.as_ref().is_some_and(|i| i.routing != self.routing());
        // Where each app goes and which tracks exist change together: moving
        // an app mid-recording would put its sound on a track the file was
        // not labelled for (or empty a track that is still in the file). A
        // new microphone device alone is the same track, so it applies now.
        let sources_changed = routing_changed && self.audio_in.as_ref().is_some_and(|i| !Self::same_but_mic_device(i.routing.as_ref(), self.routing().as_ref()));
        if self.recorder.is_some() && (video_changed || mixer_changed || sources_changed) {
            // A file can't change its streams halfway; apply after it ends.
            self.deferred_video |= video_changed;
            if (mixer_changed || sources_changed) && !self.deferred_audio {
                self.deferred_audio = true;
            }
            self.emit(Event::Deferred("Audio and video changes made while recording take effect when the recording stops.".into()));
            if !sources_changed && routing_changed {
                self.audio_in = None;
            }
            self.sync_pipeline();
            return;
        } else {
            if video_changed {
                self.video = None;
                self.encoder_name.clear();
                self.ring.clear();
            }
            if mixer_changed {
                self.mixer = None;
            }
        }
        if routing_changed || mixer_changed {
            // The layout and the routing are one unit.
            self.audio_in = None;
        }
        self.sync_pipeline();
    }

    #[cfg(target_os = "linux")]
    fn same_but_mic_device(a: Option<&audio::pipewire_capture::AudioRouting>, b: Option<&audio::pipewire_capture::AudioRouting>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => a.clone().with_mic_device(None) == b.clone().with_mic_device(None),
            (a, b) => a == b,
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn same_but_mic_device(_: Option<&audio::pipewire_capture::AudioRouting>, _: Option<&audio::pipewire_capture::AudioRouting>) -> bool {
        true
    }

    fn status(&self) -> EngineStatus {
        let profile = self.profile();
        let rec = self.recorder.as_ref();
        EngineStatus {
            backend: self.backend.label(),
            replay_enabled: self.replay_enabled,
            buffered: Duration::from_micros(self.ring.duration_us().max(0) as u64),
            buffer_target: Duration::from_secs(self.config.capture.replay_seconds as u64),
            buffer_full: self.ring.is_full(),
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
            capture_paused: self.gate.reason(),
            game: self.game.clone(),
            capture: self.capture_state,
            capture_session: self.session_gen,
            encoder: if self.encoder_name.is_empty() {
                if self.video.is_some() { "Starting…".into() } else { "Idle".into() }
            } else {
                format!("{} ({})", self.encoder_name, profile.codec)
            },
            resolution: (profile.width, profile.height),
            fps: profile.fps,
            app_memory: self.app_memory,
            audio_tracks: self.mixer.as_ref().map(|m| m.cfg.tracks.iter().map(|t| t.title.clone()).collect()).unwrap_or_default(),
            audio_pending: self.deferred_audio,
            screen: self.screen_name.clone(),
            screen_size: self.screen_size,
        }
    }

    // ---- file naming ------------------------------------------------------

    fn output_path(&mut self, kind: CaptureKind, ext: &str) -> PathBuf {
        let storage = &self.config.storage;
        let dir = match kind {
            CaptureKind::Clip => storage.folder_for(&storage.clips_dir, self.game.as_deref()),
            CaptureKind::Session | CaptureKind::Recording => storage.folder_for(&storage.sessions_dir, self.game.as_deref()),
            CaptureKind::Screenshot => storage.screenshots_dir.clone(),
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

    /// Save the last `secs` seconds, or the configured clip length.
    fn save_clip(&mut self, secs: Option<u32>) {
        self.drain_delayed(true);
        if !self.replay_enabled || self.ring.is_empty() {
            self.emit(Event::Error("The replay buffer is off or still empty.".into()));
            return;
        }
        let Some(streams) = self.streams() else {
            self.emit(Event::Error("Capture is still starting; try again in a moment.".into()));
            return;
        };
        let (container, ext) = self.container();
        let path = self.output_path(CaptureKind::Clip, ext);
        // First of all: whoever pressed the key wants to know it worked.
        self.emit(Event::ClipSaving { path: path.clone() });
        let cap = &self.config.capture;
        let secs = secs.map(|s| s.clamp(1, cap.replay_seconds.max(1))).unwrap_or_else(|| cap.clip_length());
        let packets = self.ring.snapshot(secs as i64 * 1_000_000);
        let (start, end) = match (packets.first(), packets.last()) {
            (Some(a), Some(b)) => (a.pts_us, b.pts_us),
            _ => return self.emit(Event::ClipFailed { path, error: "Nothing has been captured yet; try again in a moment.".into() }),
        };
        let duration = Duration::from_micros((end - start).max(0) as u64);
        let started = self.epoch_wall + Duration::from_micros(start.max(0) as u64);
        let buffer_cleared = self.config.capture.clear_after_save;
        if buffer_cleared {
            // The next clip starts after this one instead of overlapping it.
            self.ring.clear();
        }
        let game = self.game.clone();
        let events = self.events.clone();
        let convert = self.config.capture.auto_convert_mp4 && container == Container::Mkv;
        let audio_offset = self.config.audio.sync_offset_us();
        // Muxing a few hundred MB takes a moment; keep the engine responsive.
        // Quitting waits for it, and a crash meanwhile is recovered.
        let writing = mux::InFlight::start();
        let ticket = crate::recovery::Ticket::begin(&path, container, crate::recovery::Kind::Clip, game.as_deref());
        std::thread::spawn(move || {
            let _writing = writing;
            match mux::write_clip(&path, container, &streams, &packets, audio_offset) {
                Ok(()) => {
                    ticket.done();
                    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let _ = events.send(Event::ClipSaved { path: path.clone(), duration, bytes, game, buffer_cleared, started });
                    // After the clip itself is there to use.
                    let copy = path.with_extension("mp4");
                    if convert && mux::remux(&path, &copy, Container::Mp4).is_ok() {
                        let _ = events.send(Event::CopyMade { path: copy });
                    }
                }
                Err(e) => {
                    ticket.done();
                    let _ = events.send(Event::ClipFailed { path, error: format!("Could not save the clip: {e}") });
                }
            }
        });
    }

    // ---- recording --------------------------------------------------------

    fn start_recording(&mut self, auto: bool) {
        if self.recorder.is_some() {
            return;
        }
        let Some(streams) = self.streams() else {
            // Wake capture; the recording starts as soon as the encoder is
            // ready (see `on_video_ready`).
            self.pending_record = Some(auto);
            self.sync_pipeline();
            return;
        };
        let (container, ext) = self.container();
        let kind = if auto { CaptureKind::Session } else { CaptureKind::Recording };
        let path = self.output_path(kind, ext);
        // Written as `.part` in a crash-proof form, with a recovery note.
        let ticket = crate::recovery::Ticket::begin(&path, container, if auto { crate::recovery::Kind::Session } else { crate::recovery::Kind::Recording }, self.game.as_deref());
        // The sync offset is fixed for the whole file.
        let mut muxer = match Muxer::create_recording(&mux::part_path(&path), container, &streams) {
            Ok(m) => m.with_audio_offset(self.config.audio.sync_offset_us()),
            Err(e) => {
                ticket.done();
                return self.fail(format!("Could not start recording: {e}"));
            }
        };
        self.drain_delayed(true);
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
            ticket,
            started: Instant::now(),
            paused_total: Duration::ZERO,
            paused_at: None,
            auto,
            wait_key,
            last_video_pts: None,
            resume_gap_from: None,
            held_since: (self.gate != Gate::Open).then(Instant::now),
            held_total: Duration::ZERO,
            game: self.game.clone(),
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
        self.pending_record = None;
        self.drain_delayed(true);
        if let Some(rec) = self.recorder.take() {
            self.finish_recording(rec);
        }
        self.apply_deferred();
        self.sync_pipeline();
    }

    fn finish_recording(&mut self, rec: Recorder) {
        let duration = recording_elapsed(&rec);
        let (path, auto, game) = (rec.path.clone(), rec.auto, rec.game.clone());
        let started = rec.muxer.started();
        let began = self.epoch_wall + Duration::from_micros(rec.muxer.base_us().unwrap_or(0).max(0) as u64);
        let part = mux::part_path(&path);
        let ticket = rec.ticket;
        let res = rec.muxer.finish();
        if !started {
            let _ = std::fs::remove_file(&part);
            ticket.done();
            self.emit(Event::Error("The recording stopped before any video arrived, so nothing was saved.".into()));
            return;
        }
        if let Err(e) = res {
            // The `.part` and its note stay: the next start recovers what was written.
            return self.fail(format!("Could not finish the recording ({e}). Cinder will try to recover it the next time it starts."));
        }
        let container = self.config.capture.container;
        let convert = self.config.capture.auto_convert_mp4 && container == Container::Mkv;
        let events = self.events.clone();
        // Matroska is final as written. Fragmented MP4 becomes an ordinary
        // MP4 (index at the front, for every player and editor) by a stream
        // copy, off the engine thread; if that fails the fragmented file is
        // kept, which still plays.
        let writing = mux::InFlight::start();
        std::thread::spawn(move || {
            let _writing = writing;
            let placed = match container {
                Container::Mkv => std::fs::rename(&part, &path).map_err(|e| e.to_string()),
                Container::Mp4 => match mux::remux(&part, &path, Container::Mp4) {
                    Ok(()) => {
                        let _ = std::fs::remove_file(&part);
                        Ok(())
                    }
                    Err(e) => {
                        tracing::warn!("could not finalise {} ({e}); keeping the fragmented MP4", path.display());
                        std::fs::rename(&part, &path).map_err(|e| e.to_string())
                    }
                },
            };
            if let Err(e) = placed {
                let _ = events.send(Event::Error(format!("Could not save the recording as {} ({e}). It is kept as {}.", path.display(), part.display())));
                return;
            }
            ticket.done();
            let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if convert {
                let _ = mux::remux(&path, &path.with_extension("mp4"), Container::Mp4);
            }
            let _ = events.send(Event::RecordingSaved { path, duration, bytes, auto_session: auto, game, started: began });
        });
    }

    // ---- screenshots ------------------------------------------------------

    /// Take the next frame the screen delivers, so the shot is current. A
    /// paused share is resumed for it (no prompt: the session is still open).
    fn request_snapshot(&mut self, kind: ScreenshotKind, area: Option<crate::area::Rect>) {
        if let Gate::Blocked(app) = &self.gate {
            self.emit(Event::Error(format!("No screenshot: \"{app}\" is on your never-record list and is in front.")));
            return;
        }
        let seq = self.session.as_ref().map(|s| s.mailbox.seq()).unwrap_or(0);
        // Frames shared on the GPU carry no pixels in memory unless asked.
        if let Some(s) = self.session.as_ref() {
            s.want_cpu(true);
        }
        self.pending_screenshot = Some(PendingShot { kind, area, after_seq: seq, asked: Instant::now() });
        self.sync_pipeline();
    }

    fn poll_screenshot(&mut self) {
        let Some(shot) = self.pending_screenshot else { return };
        let latest = self.session.as_ref().and_then(|s| s.mailbox.latest());
        match latest {
            Some((seq, frame)) if seq > shot.after_seq && !frame.data.is_empty() => {
                self.pending_screenshot = None;
                if let Some(s) = self.session.as_ref() {
                    s.want_cpu(false);
                }
                self.save_screenshot(&frame, shot.area);
                let _ = shot.kind;
                self.sync_pipeline();
            }
            _ if shot.asked.elapsed() > Duration::from_secs(60) => {
                self.pending_screenshot = None;
                self.emit(Event::Error("The screen did not send a frame, so no screenshot was taken.".into()));
                self.sync_pipeline();
            }
            _ => {}
        }
    }

    /// Show the picker off the engine thread; the answer comes back as
    /// `EngineMsg::AreaPicked`.
    fn pick_area(&mut self, kind: ScreenshotKind) {
        if self.picking_area {
            return;
        }
        if let Gate::Blocked(app) = &self.gate {
            self.emit(Event::Error(format!("No screenshot: \"{app}\" is on your never-record list and is in front.")));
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
        let peak = self.profile().hdr_peak_nits as f32;
        std::thread::spawn(move || match crate::screenshot::save(&frame, &path, fmt, peak) {
            Ok(png_for_clipboard) => {
                let copied = clipboard && crate::screenshot::copy_png_to_clipboard(&png_for_clipboard);
                let _ = events.send(Event::ScreenshotSaved { path, copied_to_clipboard: copied });
            }
            Err(e) => {
                let _ = events.send(Event::Error(format!("Could not save the screenshot: {e}")));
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
    let held_now = r.held_since.map(|p| p.elapsed()).unwrap_or_default();
    r.started.elapsed().saturating_sub(r.paused_total + paused_now + r.held_total + held_now)
}

/// Encode at a constant frame rate: each tick takes the newest frame from
/// the capture session (or repeats the last one if the compositor sent
/// nothing new, which happens on static screens) and encodes it with the
/// tick's timestamp. Keyframes are requested exactly every keyframe
/// interval, so the replay buffer can slide in precise steps whatever the
/// encoder's own GOP handling does.
fn spawn_video_encoder(profile: EncoderProfile, source: FrameSource, tx: Sender<EngineMsg>, stop: Arc<AtomicBool>, gated: Arc<AtomicBool>, epoch: Instant, generation: u64) {
    std::thread::Builder::new()
        .name("cinder-video-enc".into())
        .spawn(move || {
            crate::yield_to_games();
            let latest = || source.lock().expect("frame source poisoned").clone().and_then(|m| m.latest());
            // HDR10 or SDR file. Auto follows the screen, so it waits for the
            // first frame to see what the desktop sends.
            let hdr = match profile.effective_hdr() {
                HdrMode::Off => false,
                HdrMode::On => true,
                HdrMode::Auto => loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some((_, f)) = latest() {
                        break f.color == crate::media::color::SourceColor::Hdr10;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                },
            };
            let (mut enc, notes) = match VideoEncoder::open_best(&profile, hdr) {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx.send(EngineMsg::VideoFailed(generation, e.to_string()));
                    return;
                }
            };
            let _ = tx.send(EngineMsg::VideoReady {
                generation,
                info: enc.stream_info(),
                encoder: enc.name().to_string(),
                size: (profile.width, profile.height),
                notes,
            });
            let frame_us = 1_000_000 / profile.fps.max(1) as i64;
            let key_us = ((profile.keyframe_interval_s.max(0.05) as f64 * 1e6) as i64).max(frame_us);
            let mut held: Option<Arc<RawVideoFrame>> = None;
            let mut last_key: Option<i64> = None;
            let mut next_tick_us = epoch.elapsed().as_micros() as i64;
            while !stop.load(Ordering::Relaxed) {
                let now_us = epoch.elapsed().as_micros() as i64;
                if next_tick_us > now_us {
                    std::thread::sleep(Duration::from_micros((next_tick_us - now_us) as u64));
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if gated.load(Ordering::Relaxed) {
                    // Capture is paused: encode nothing, forget the last
                    // frame (it may show what the pause is for), and start
                    // again on a keyframe.
                    held = None;
                    last_key = None;
                    next_tick_us = epoch.elapsed().as_micros() as i64 + frame_us;
                    continue;
                }
                if let Some((_, f)) = latest() {
                    held = Some(f);
                }
                let Some(frame) = held.as_ref() else {
                    next_tick_us += frame_us;
                    continue;
                };
                let force_key = last_key.is_none_or(|k| next_tick_us - k >= key_us);
                match enc.encode_at(frame, next_tick_us, force_key) {
                    Ok(packets) => {
                        if let Some(k) = packets.iter().rev().find(|p| p.keyframe).map(|p| p.pts_us) {
                            last_key = Some(last_key.map_or(k, |l| l.max(k)));
                        }
                        if force_key {
                            last_key = Some(last_key.map_or(next_tick_us, |l| l.max(next_tick_us)));
                        }
                        if !packets.is_empty() && tx.send(EngineMsg::Packets(Producer::Video(generation), packets)).is_err() {
                            break;
                        }
                    }
                    Err(e) => tracing::warn!("video encode: {e}"),
                }
                next_tick_us += frame_us;
                // If we fell far behind (slow encoder), skip ahead instead of bursting.
                let now_us = epoch.elapsed().as_micros() as i64;
                if now_us - next_tick_us > frame_us * 4 {
                    next_tick_us = now_us;
                }
            }
            // Replaced or stopped: whatever the encoder still holds belongs to
            // a stream nobody will write any more, so it is not flushed.
        })
        .expect("spawn encoder thread");
}

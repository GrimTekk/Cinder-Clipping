//! Audio: sources push interleaved stereo f32 at 48 kHz into per-source
//! queues; the mixer thread pulls 10 ms at a time on a steady clock, builds
//! the Game, Mic and per-app tracks and the Master mix, measures levels and
//! encodes each track.
//!
//! The layout, in file order: Master (everything, for players that only
//! play the first track), Game (every app without a track of its own), Mic,
//! then one track per chosen app. It is fixed for as long as the mixer
//! runs; the engine only ever changes it between files.
//!
//! Isolation: every queue belongs to exactly one track, and the capture side
//! guarantees each queue is only ever fed by the sources meant for it (see
//! `pipewire_capture`). The Game, Mic and app tracks are therefore
//! disjoint, and Master is their sum with the desktop / microphone balance
//! applied, so every sound is in Master exactly once.

#[cfg(target_os = "linux")]
pub mod pipewire_capture;
pub mod tone;

use crate::engine::EngineMsg;
use crate::media::audio_enc::{AudioEncoder, SAMPLE_RATE};
use crate::media::StreamInfo;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An audio track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Track {
    Master,
    /// Every app without a track of its own.
    Game,
    Mic,
    /// The n-th app on the app-track list (Discord, Spotify…).
    App(u8),
}

impl Track {
    /// Engine stream id (0 is video). Fixed per track, so the ids of the
    /// first tracks match files from before app tracks.
    pub fn stream(self) -> u8 {
        match self {
            Track::Master => 1,
            Track::Game => 2,
            Track::Mic => 3,
            Track::App(i) => 4 + i,
        }
    }

    /// Short name for logs and capture node names.
    pub fn key(self) -> String {
        match self {
            Track::Master => "master".into(),
            Track::Game => "game".into(),
            Track::Mic => "mic".into(),
            Track::App(i) => format!("app{i}"),
        }
    }
}

/// One track in the layout, with the title written into files.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackSpec {
    pub track: Track,
    pub title: String,
}

impl TrackSpec {
    pub fn new(track: Track, title: impl Into<String>) -> Self {
        Self { track, title: title.into() }
    }
}

/// Up to this much audio is queued per source before old samples are dropped.
const MAX_QUEUE_SAMPLES: usize = (SAMPLE_RATE as usize / 5) * 2; // 200 ms stereo
const CHUNK_FRAMES: usize = (SAMPLE_RATE / 100) as usize; // 10 ms

/// The app behind a per-app capture, lower-cased, for deciding whether it
/// is part of a running game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppKey {
    pub pid: Option<u32>,
    pub binary: String,
    pub name: String,
    pub id: String,
}

/// A queue one capture stream writes into.
#[derive(Clone)]
pub struct SourceQueue {
    /// For an app's stream, `Game` means "the Game track while it belongs
    /// to a running game, else nothing".
    pub track: Track,
    pub app: Option<Arc<AppKey>>,
    /// The game this app was last found in, and the games revision that
    /// answer is for.
    game: Arc<Mutex<(u32, Option<String>)>>,
    pub buf: Arc<Mutex<VecDeque<f32>>>,
    /// How many links into this queue's capture stream come from a source
    /// that does not belong on its track. While any do, nothing it
    /// delivers is kept: a wrong link can never put, say, the microphone
    /// on the Game track, whatever the session manager decides.
    blocked: Arc<AtomicU32>,
    /// The least left over after a take, and how many takes, this second:
    /// a backlog that never drains is lateness, not jitter.
    backlog: Arc<Mutex<(usize, u32)>>,
}

/// Over a second, a queue that never dropped below this much is late…
const STANDING_BACKLOG: usize = (SAMPLE_RATE as usize / 25) * 2; // 40 ms stereo
/// …and is trimmed back to this, leaving room for the next delivery.
const BACKLOG_KEEP: usize = (SAMPLE_RATE as usize / 100) * 2; // 10 ms stereo

impl SourceQueue {
    pub fn new(track: Track) -> Self {
        Self {
            track,
            app: None,
            game: Arc::new(Mutex::new((u32::MAX, None))),
            buf: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_QUEUE_SAMPLES))),
            blocked: Arc::new(AtomicU32::new(0)),
            backlog: Arc::new(Mutex::new((usize::MAX, 0))),
        }
    }

    /// A queue for one app's stream.
    pub fn for_app(track: Track, key: AppKey) -> Self {
        Self { app: Some(Arc::new(key)), ..Self::new(track) }
    }

    /// Throw away what is queued (sound that is not recorded).
    fn discard(&self) {
        self.buf.lock().expect("audio queue poisoned").clear();
    }

    /// A foreign source was linked in: discard input until it is gone.
    pub fn block(&self) {
        self.blocked.fetch_add(1, Ordering::AcqRel);
        self.buf.lock().expect("audio queue poisoned").clear();
    }

    /// One foreign link went away.
    pub fn unblock(&self) {
        let _ = self.blocked.try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
    }

    pub fn is_blocked(&self) -> bool {
        self.blocked.load(Ordering::Acquire) > 0
    }

    /// Append interleaved stereo samples, dropping the oldest if the mixer is behind.
    pub fn push(&self, samples: &[f32]) {
        if self.is_blocked() {
            return;
        }
        let mut q = self.buf.lock().expect("audio queue poisoned");
        q.extend(samples.iter().copied());
        let excess = q.len().saturating_sub(MAX_QUEUE_SAMPLES);
        if excess > 0 {
            q.drain(..excess + excess % 2);
        }
    }

    pub(crate) fn take_into(&self, out: &mut [f32]) {
        let mut q = self.buf.lock().expect("audio queue poisoned");
        let n = out.len().min(q.len());
        for (o, s) in out.iter_mut().zip(q.drain(..n)) {
            *o += s;
        }
        // A source whose clock runs a touch fast (or that started with a
        // burst) leaves a backlog that would otherwise stay: meters lag and
        // the track drifts behind the picture. Once a second, drop what never
        // drained, keeping a little for jitter.
        let mut b = self.backlog.lock().expect("audio queue poisoned");
        b.0 = b.0.min(q.len());
        b.1 += 1;
        if b.1 >= 100 {
            if b.0 != usize::MAX && b.0 > STANDING_BACKLOG {
                let drop = (b.0 - BACKLOG_KEEP) & !1;
                let len = q.len();
                q.drain(..drop.min(len));
            }
            *b = (usize::MAX, 0);
        }
    }
}

/// Settings the mixer reads live, so changing them never restarts capture.
pub struct MixerControls {
    pub mic_muted: AtomicBool,
    /// Mic gain as a linear factor * 1000.
    pub mic_gain_milli: std::sync::atomic::AtomicU32,
    pub metering: AtomicBool,
    /// RNNoise on the mic.
    pub noise_suppression: AtomicBool,
    /// Noise gate threshold as a linear level * 1_000_000; 0 is off.
    pub gate_micro: std::sync::atomic::AtomicU32,
    /// Fold the mic to mono.
    pub mic_mono: AtomicBool,
    /// Master-mix gains for the desktop (Game and app tracks) and the mic, as
    /// linear factors * 1000.
    pub desktop_mix_milli: AtomicU32,
    pub mic_mix_milli: AtomicU32,
    /// Registered capture queues; sources can come and go while running.
    pub sources: Mutex<Vec<SourceQueue>>,
    /// Apps playing sound right now, as the capture side sees them, and
    /// a counter bumped on every change (the mixer reports changes).
    pub playing: Mutex<Vec<crate::protocol::PlayingApp>>,
    pub playing_rev: AtomicU32,
    /// The games running now (from the game watcher) and a revision.
    pub games: Mutex<Vec<crate::games::RunningGame>>,
    pub games_rev: AtomicU32,
    /// Lower-case names of games whose sound is left out, live.
    pub muted_games: Mutex<Vec<String>>,
}

impl MixerControls {
    pub fn new(mic_muted: bool, mic_gain_db: f32) -> Arc<Self> {
        Arc::new(Self {
            mic_muted: AtomicBool::new(mic_muted),
            mic_gain_milli: std::sync::atomic::AtomicU32::new((db_to_linear(mic_gain_db) * 1000.0) as u32),
            metering: AtomicBool::new(true),
            noise_suppression: AtomicBool::new(false),
            gate_micro: std::sync::atomic::AtomicU32::new(0),
            mic_mono: AtomicBool::new(false),
            desktop_mix_milli: AtomicU32::new(1000),
            mic_mix_milli: AtomicU32::new(1000),
            sources: Mutex::new(Vec::new()),
            playing: Mutex::new(Vec::new()),
            playing_rev: AtomicU32::new(0),
            games: Mutex::new(Vec::new()),
            games_rev: AtomicU32::new(0),
            muted_games: Mutex::new(Vec::new()),
        })
    }

    /// Apply every live audio setting from the config: gain, mono,
    /// processing and the Master balance. Nothing restarts.
    pub fn apply(&self, a: &cinder_core::config::Audio) {
        self.set_mic_gain_db(a.mic_gain_db);
        self.set_processing(a.mic_noise_suppression, a.mic_noise_gate_db);
        self.mic_mono.store(a.mic_mono, Ordering::Relaxed);
        let (desktop, mic) = a.balance_gains();
        self.desktop_mix_milli.store((desktop * 1000.0).round() as u32, Ordering::Relaxed);
        self.mic_mix_milli.store((mic * 1000.0).round() as u32, Ordering::Relaxed);
        let muted: Vec<String> = a.muted_games.iter().map(|g| g.trim().to_lowercase()).filter(|g| !g.is_empty()).collect();
        *self.muted_games.lock().expect("muted poisoned") = muted;
    }

    /// The running games changed.
    pub fn set_games(&self, games: Vec<crate::games::RunningGame>) {
        *self.games.lock().expect("games poisoned") = games;
        self.games_rev.fetch_add(1, Ordering::Relaxed);
    }

    /// The running game an app's stream belongs to.
    pub fn game_of(&self, key: &AppKey) -> Option<String> {
        let games = self.games.lock().expect("games poisoned");
        games.iter().find(|g| crate::games::stream_is_game(g, key.pid, [&key.binary, &key.name, &key.id])).map(|g| g.name.clone())
    }

    /// Whether a game's sound is left out.
    pub fn game_muted(&self, game: &str) -> bool {
        let g = game.to_lowercase();
        self.muted_games.lock().expect("muted poisoned").contains(&g)
    }

    /// Where an app's queue sends its sound this moment (cached until the
    /// games change): the game's name when it goes on the Game track.
    fn live_game(&self, q: &SourceQueue) -> Option<String> {
        let key = q.app.as_ref()?;
        let rev = self.games_rev.load(Ordering::Relaxed);
        let mut c = q.game.lock().expect("game cache poisoned");
        if c.0 != rev {
            *c = (rev, self.game_of(key));
        }
        c.1.clone()
    }

    pub fn add(&self, q: SourceQueue) {
        self.sources.lock().expect("sources poisoned").push(q);
    }

    /// Unregister one queue (an app stopped playing audio).
    pub fn remove(&self, q: &SourceQueue) {
        self.sources.lock().expect("sources poisoned").retain(|x| !Arc::ptr_eq(&x.buf, &q.buf));
    }

    /// Unregister every queue (the capture side is being rebuilt).
    pub fn clear_sources(&self) {
        self.sources.lock().expect("sources poisoned").clear();
    }

    /// An app started playing (keyed by its stream's node id).
    pub fn app_playing(&self, app: crate::protocol::PlayingApp) {
        let mut p = self.playing.lock().expect("playing poisoned");
        p.retain(|a| a.node != app.node);
        p.push(app);
        self.playing_rev.fetch_add(1, Ordering::Relaxed);
    }

    /// An app's stream went away.
    pub fn app_stopped(&self, node: u32) {
        let mut p = self.playing.lock().expect("playing poisoned");
        let before = p.len();
        p.retain(|a| a.node != node);
        if p.len() != before {
            self.playing_rev.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Forget every playing app (the capture side is being rebuilt).
    pub fn clear_playing(&self) {
        self.playing.lock().expect("playing poisoned").clear();
        self.playing_rev.fetch_add(1, Ordering::Relaxed);
    }

    /// The playing apps, one entry per app (an app can have several
    /// streams), with the game each belongs to filled in.
    pub fn playing_apps(&self) -> Vec<crate::protocol::PlayingApp> {
        let mut out: Vec<crate::protocol::PlayingApp> = Vec::new();
        let list = self.playing.lock().expect("playing poisoned").clone();
        for mut a in list {
            if out.iter().any(|o| o.matcher == a.matcher) {
                continue;
            }
            if a.track.is_none() && !a.blocked {
                let key = AppKey { pid: a.pid, binary: a.binary.to_lowercase(), name: a.name.to_lowercase(), id: a.app_id.to_lowercase() };
                a.game = self.game_of(&key);
                if let Some(g) = &a.game
                    && !self.game_muted(g)
                {
                    a.track = Some("Game".into());
                }
            }
            out.push(a);
        }
        out.sort_by_key(|a| a.name.to_lowercase());
        out
    }

    pub fn set_mic_gain_db(&self, db: f32) {
        self.mic_gain_milli.store((db_to_linear(db) * 1000.0) as u32, Ordering::Relaxed);
    }

    /// Apply the mic processing settings from the config, live.
    pub fn set_processing(&self, noise_suppression: bool, gate_db: Option<f32>) {
        self.noise_suppression.store(noise_suppression, Ordering::Relaxed);
        let gate = gate_db.map(|db| (db_to_linear(db) * 1_000_000.0) as u32).unwrap_or(0);
        self.gate_micro.store(gate, Ordering::Relaxed);
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// What the mixer encodes. Changing any of this changes the files' audio
/// streams, so it restarts the mixer (but never the screen capture).
#[derive(Debug, Clone, PartialEq)]
pub struct MixerConfig {
    pub tracks: Vec<TrackSpec>,
    pub bitrate_kbps: u32,
    pub opus: bool,
}

/// Open encoders for the enabled tracks and start the mixer thread. Returns
/// the stream infos so the muxer knows what to expect.
pub fn start_mixer(
    cfg: MixerConfig,
    controls: Arc<MixerControls>,
    tx: Sender<EngineMsg>,
    stop: Arc<AtomicBool>,
    epoch: Instant,
    generation: u64,
) -> Result<Vec<(u8, StreamInfo)>, String> {
    let mut encoders = Vec::new();
    for spec in &cfg.tracks {
        let enc = AudioEncoder::open(spec.track.stream(), &spec.title, cfg.bitrate_kbps, cfg.opus).map_err(|e| format!("{} track: {e}", spec.title))?;
        encoders.push((spec.track, enc));
    }
    let infos = encoders.iter().map(|(t, e)| (t.stream(), e.stream_info())).collect();
    let apps = cfg.tracks.iter().filter_map(|s| if let Track::App(i) = s.track { Some(i as usize + 1) } else { None }).max().unwrap_or(0);
    // Meter slots: one per track in layout order, then the raw mic input.
    let slots = cfg.tracks.len();

    std::thread::Builder::new()
        .name("cinder-mixer".into())
        .spawn(move || {
            let mut denoise: Option<Denoiser> = None;
            let n = CHUNK_FRAMES * 2;
            let mut game = vec![0f32; n];
            let mut mic = vec![0f32; n];
            let mut app_bufs = vec![vec![0f32; n]; apps];
            let mut desktop = vec![0f32; n];
            let mut master = vec![0f32; n];
            // Meter accumulators: peak and sum of squares per track, plus
            // the raw mic input; sent about 33 times a second.
            let mut peaks = vec![0f32; slots + 1];
            let mut squares = vec![0f64; slots + 1];
            let mut metered: usize = 0;
            let mut chunks: u64 = 0;
            let mut playing_seen = u32::MAX;
            let start = Instant::now();
            let start_us = epoch.elapsed().as_micros() as i64;
            while !stop.load(Ordering::Relaxed) {
                // Pace on the wall clock so audio and video share one timeline.
                let due = start + Duration::from_micros(chunks * 10_000);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));

                for b in [&mut game, &mut mic].into_iter().chain(app_bufs.iter_mut()) {
                    b.iter_mut().for_each(|s| *s = 0.0);
                }
                for q in controls.sources.lock().expect("sources poisoned").iter() {
                    match q.track {
                        // An app's stream is on Game only while it belongs
                        // to a running game that is not muted.
                        Track::Game if q.app.is_some() => match controls.live_game(q) {
                            Some(g) if !controls.game_muted(&g) => q.take_into(&mut game),
                            _ => q.discard(),
                        },
                        Track::Game => q.take_into(&mut game),
                        Track::Mic => q.take_into(&mut mic),
                        Track::App(i) => {
                            if let Some(b) = app_bufs.get_mut(i as usize) {
                                q.take_into(b);
                            }
                        }
                        Track::Master => {}
                    }
                }
                let metering = controls.metering.load(Ordering::Relaxed);
                let g = controls.mic_gain_milli.load(Ordering::Relaxed) as f32 / 1000.0;
                if controls.mic_mono.load(Ordering::Relaxed) {
                    downmix_mono(&mut mic);
                }
                if metering {
                    // The mic as it arrives (after gain), so the gate can be
                    // set by eye even while muted or gated.
                    let (p, sq) = mic.iter().fold((0f32, 0f64), |(p, sq), s| {
                        let v = s * g;
                        (p.max(v.abs()), sq + (v as f64) * (v as f64))
                    });
                    peaks[slots] = peaks[slots].max(p.min(1.0));
                    squares[slots] += sq;
                }
                if controls.mic_muted.load(Ordering::Relaxed) {
                    mic.iter_mut().for_each(|s| *s = 0.0);
                } else {
                    mic.iter_mut().for_each(|s| *s *= g);
                    // Suppression can be switched on and off live; the model
                    // is only kept while it is in use.
                    if controls.noise_suppression.load(Ordering::Relaxed) {
                        denoise.get_or_insert_with(Denoiser::new).process(&mut mic);
                    } else {
                        denoise = None;
                    }
                    let gate = controls.gate_micro.load(Ordering::Relaxed);
                    if gate > 0 {
                        let th = gate as f32 / 1_000_000.0;
                        let peak = mic.iter().fold(0f32, |a, s| a.max(s.abs()));
                        if peak < th {
                            mic.iter_mut().for_each(|s| *s = 0.0);
                        }
                    }
                }
                let dg = controls.desktop_mix_milli.load(Ordering::Relaxed) as f32 / 1000.0;
                let mg = controls.mic_mix_milli.load(Ordering::Relaxed) as f32 / 1000.0;
                desktop.copy_from_slice(&game);
                for b in &app_bufs {
                    desktop.iter_mut().zip(b).for_each(|(d, s)| *d += s);
                }
                mix_master(&mut master, &desktop, &mic, dg, mg);

                let buf_of = |t: Track| -> &[f32] {
                    match t {
                        Track::Master => &master,
                        Track::Game => &game,
                        Track::Mic => &mic,
                        Track::App(i) => &app_bufs[i as usize],
                    }
                };
                let pts_us = start_us + (chunks as i64) * 10_000;
                let mut packets = Vec::new();
                for (t, enc) in encoders.iter_mut() {
                    match enc.push(buf_of(*t), pts_us) {
                        Ok(p) => packets.extend(p),
                        Err(e) => tracing::warn!("audio encode {}: {e}", t.key()),
                    }
                }
                if !packets.is_empty() && tx.send(EngineMsg::Packets(crate::engine::Producer::Audio(generation), packets)).is_err() {
                    break;
                }

                if metering {
                    for (i, spec) in cfg.tracks.iter().enumerate() {
                        let (p, sq) = buf_of(spec.track).iter().fold((0f32, 0f64), |(p, sq), s| (p.max(s.abs()), sq + (*s as f64) * (*s as f64)));
                        peaks[i] = peaks[i].max(p.min(1.0));
                        squares[i] += sq;
                    }
                    metered += n;
                    // ~33 updates a second is plenty for meters.
                    if chunks.is_multiple_of(3) && metered > 0 {
                        let level = |i: usize| crate::protocol::Level { peak: peaks[i], rms: ((squares[i] / metered as f64).sqrt() as f32).min(1.0) };
                        let levels = crate::protocol::TrackLevels { tracks: (0..slots).map(level).collect(), mic_input: level(slots) };
                        let _ = tx.send(EngineMsg::Levels(levels));
                        peaks.iter_mut().for_each(|p| *p = 0.0);
                        squares.iter_mut().for_each(|s| *s = 0.0);
                        metered = 0;
                    }
                }
                // Which apps are playing, whenever that changes (checked
                // every 100 ms, metering or not).
                if chunks.is_multiple_of(10) {
                    let rev = controls.playing_rev.load(Ordering::Relaxed).wrapping_add(controls.games_rev.load(Ordering::Relaxed).wrapping_mul(7919));
                    if rev != playing_seen {
                        playing_seen = rev;
                        let _ = tx.send(EngineMsg::Playing(controls.playing_apps()));
                    }
                }
                chunks += 1;
            }
            // Stopped: a replacement mixer (or nothing) takes over from here,
            // so the encoders' last few milliseconds are simply dropped.
        })
        .map_err(|e| e.to_string())?;
    Ok(infos)
}

/// Both channels become their average (interleaved stereo, in place).
pub fn downmix_mono(stereo: &mut [f32]) {
    for s in stereo.chunks_exact_mut(2) {
        let m = (s[0] + s[1]) * 0.5;
        s[0] = m;
        s[1] = m;
    }
}

/// Master = the desktop (Game plus every app track) and the mic, each with
/// its balance gain, clipped to full scale. Every source is in exactly one
/// input track, so nothing is counted twice.
pub fn mix_master(master: &mut [f32], desktop: &[f32], mic: &[f32], desktop_gain: f32, mic_gain: f32) {
    for (i, m) in master.iter_mut().enumerate() {
        *m = (desktop[i] * desktop_gain + mic[i] * mic_gain).clamp(-1.0, 1.0);
    }
}

/// RNNoise-based noise suppression (via `nnnoiseless`), stereo in/out.
pub struct Denoiser {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    input: Vec<f32>,
    output: VecDeque<f32>,
}

impl Denoiser {
    pub fn new() -> Self {
        Self { state: nnnoiseless::DenoiseState::new(), input: Vec::new(), output: VecDeque::new() }
    }

    /// Denoise in place. Works on the mono sum (mics are mono) and writes it
    /// back to both channels. Adds one RNNoise frame (10 ms) of latency.
    pub fn process(&mut self, stereo: &mut [f32]) {
        const FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
        for s in stereo.chunks_exact(2) {
            // RNNoise expects 16-bit range samples.
            self.input.push((s[0] + s[1]) * 0.5 * 32767.0);
        }
        let mut out = [0f32; FRAME];
        while self.input.len() >= FRAME {
            let frame: Vec<f32> = self.input.drain(..FRAME).collect();
            self.state.process_frame(&mut out, &frame);
            self.output.extend(out.iter().map(|v| v / 32767.0));
        }
        for s in stereo.chunks_exact_mut(2) {
            let v = self.output.pop_front().unwrap_or(0.0);
            s[0] = v;
            s[1] = v;
        }
    }
}

impl Default for Denoiser {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_drops_oldest_when_full() {
        let q = SourceQueue::new(Track::Game);
        q.push(&vec![1.0; MAX_QUEUE_SAMPLES]);
        q.push(&[2.0, 2.0]);
        let buf = q.buf.lock().unwrap();
        assert_eq!(buf.len(), MAX_QUEUE_SAMPLES);
        assert_eq!(*buf.back().unwrap(), 2.0);
    }

    #[test]
    fn a_standing_backlog_is_trimmed_but_jitter_is_kept() {
        let q = SourceQueue::new(Track::Mic);
        let chunk = CHUNK_FRAMES * 2;
        // 150 ms queued up front, then one chunk in per chunk out: late.
        q.push(&vec![0.1; chunk * 15]);
        let mut out = vec![0f32; chunk];
        for _ in 0..100 {
            q.push(&vec![0.1; chunk]);
            q.take_into(&mut out);
        }
        let left = q.buf.lock().unwrap().len();
        assert!(left <= BACKLOG_KEEP, "left {left}");
        // Deliveries in bursts (40 ms at a time) are not trimmed.
        let q = SourceQueue::new(Track::Mic);
        for i in 0..200 {
            if i % 4 == 0 {
                q.push(&vec![0.1; chunk * 4]);
            }
            q.take_into(&mut out);
        }
        assert!(q.buf.lock().unwrap().len() <= chunk * 4);
    }

    #[test]
    fn take_mixes_additively_and_zero_fills() {
        let q = SourceQueue::new(Track::Game);
        q.push(&[0.25, 0.25]);
        let mut out = [0.5f32; 4];
        q.take_into(&mut out);
        assert_eq!(out, [0.75, 0.75, 0.5, 0.5]);
    }

    #[test]
    fn controls_track_sources_and_processing() {
        let c = MixerControls::new(false, 0.0);
        let (a, b) = (SourceQueue::new(Track::Game), SourceQueue::new(Track::Mic));
        c.add(a.clone());
        c.add(b.clone());
        c.remove(&a);
        assert_eq!(c.sources.lock().unwrap().len(), 1);
        c.clear_sources();
        assert!(c.sources.lock().unwrap().is_empty());
        c.set_processing(true, Some(-40.0));
        assert!(c.noise_suppression.load(Ordering::Relaxed));
        assert_eq!(c.gate_micro.load(Ordering::Relaxed), 10_000);
        c.set_processing(false, None);
        assert_eq!(c.gate_micro.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn blocked_queue_discards_input() {
        let q = SourceQueue::new(Track::Game);
        q.push(&[0.5, 0.5]);
        q.block();
        assert!(q.buf.lock().unwrap().is_empty(), "blocking drops what a foreign source already delivered");
        q.push(&[0.5, 0.5]);
        assert!(q.buf.lock().unwrap().is_empty());
        q.unblock();
        q.unblock(); // never underflows
        q.push(&[0.25, 0.25]);
        assert_eq!(q.buf.lock().unwrap().len(), 2);
    }

    #[test]
    fn master_counts_each_source_once() {
        let (desktop, mic) = ([0.375f32; 4], [0.5f32; 4]);
        let mut master = [0f32; 4];
        mix_master(&mut master, &desktop, &mic, 1.0, 1.0);
        assert_eq!(master, [0.875; 4]);
        mix_master(&mut master, &desktop, &mic, 1.0, 0.0);
        assert_eq!(master, [0.375; 4], "a silent mic leaves only the desktop");
        mix_master(&mut master, &desktop, &[0.0; 4], 1.0, 1.0);
        assert_eq!(master, [0.375; 4], "no mic input, no mic in Master");
    }

    #[test]
    fn stream_ids_keep_the_old_layout() {
        assert_eq!([Track::Master, Track::Game, Track::Mic, Track::App(0), Track::App(2)].map(Track::stream), [1, 2, 3, 4, 6]);
    }

    #[test]
    fn playing_apps_are_one_per_app() {
        let c = MixerControls::new(false, 0.0);
        let app = |node, name: &str| crate::protocol::PlayingApp { node, name: name.into(), matcher: name.to_lowercase(), ..Default::default() };
        c.app_playing(app(10, "Spotify"));
        c.app_playing(app(11, "Spotify"));
        c.app_playing(app(12, "Discord"));
        assert_eq!(c.playing_apps().iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Discord", "Spotify"]);
        let rev = c.playing_rev.load(Ordering::Relaxed);
        c.app_stopped(99);
        assert_eq!(c.playing_rev.load(Ordering::Relaxed), rev, "an unknown node changes nothing");
        c.app_stopped(12);
        assert_eq!(c.playing_apps().len(), 1);
    }

    #[test]
    fn only_running_games_reach_the_game_track() {
        let c = MixerControls::new(false, 0.0);
        let key = AppKey { pid: Some(42), binary: "hades.exe".into(), ..Default::default() };
        let q = SourceQueue::for_app(Track::Game, key);
        assert_eq!(c.live_game(&q), None, "no game running: not recorded");
        c.set_games(vec![crate::games::RunningGame { name: "Hades".into(), pids: vec![42], keys: vec!["hades".into()] }]);
        assert_eq!(c.live_game(&q).as_deref(), Some("Hades"));
        let a = cinder_core::config::Audio { muted_games: vec!["hades".into()], ..Default::default() };
        c.apply(&a);
        assert!(c.game_muted("Hades"));
    }

    #[test]
    fn mono_averages_channels() {
        let mut s = [1.0f32, 0.0, 0.2, 0.4];
        downmix_mono(&mut s);
        assert_eq!(s, [0.5, 0.5, 0.3, 0.3]);
    }

    #[test]
    fn live_settings_apply() {
        let c = MixerControls::new(false, 0.0);
        let mut a = cinder_core::config::Audio { mic_mono: true, mix_balance: 0.5, ..Default::default() };
        c.apply(&a);
        assert!(c.mic_mono.load(Ordering::Relaxed));
        assert_eq!(c.desktop_mix_milli.load(Ordering::Relaxed), 250);
        assert_eq!(c.mic_mix_milli.load(Ordering::Relaxed), 1000);
        a.mix_balance = -0.5;
        c.apply(&a);
        assert_eq!(c.desktop_mix_milli.load(Ordering::Relaxed), 1000);
        assert_eq!(c.mic_mix_milli.load(Ordering::Relaxed), 250);
    }

    #[test]
    fn denoiser_keeps_length() {
        let mut d = Denoiser::new();
        let mut buf = vec![0.1f32; CHUNK_FRAMES * 2];
        d.process(&mut buf);
        assert_eq!(buf.len(), CHUNK_FRAMES * 2);
    }
}

//! Audio: sources push interleaved stereo f32 at 48 kHz into per-source
//! queues; the mixer thread pulls 10 ms at a time on a steady clock, builds
//! the Game / Mic / Comms tracks and the Master mix, measures levels and
//! encodes each enabled track.

#[cfg(target_os = "linux")]
pub mod pipewire_capture;
pub mod tone;

use crate::engine::EngineMsg;
use crate::media::audio_enc::{AudioEncoder, SAMPLE_RATE};
use crate::media::StreamInfo;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Engine stream ids for audio tracks (0 is video).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Track {
    Master = 1,
    Game = 2,
    Mic = 3,
    Comms = 4,
}

impl Track {
    pub fn title(self) -> &'static str {
        match self {
            Track::Master => "Master",
            Track::Game => "Game",
            Track::Mic => "Mic",
            Track::Comms => "Comms",
        }
    }
}

/// Up to this much audio is queued per source before old samples are dropped.
const MAX_QUEUE_SAMPLES: usize = (SAMPLE_RATE as usize / 5) * 2; // 200 ms stereo
const CHUNK_FRAMES: usize = (SAMPLE_RATE / 100) as usize; // 10 ms

/// A queue one capture stream writes into.
#[derive(Clone)]
pub struct SourceQueue {
    pub track: Track,
    pub buf: Arc<Mutex<VecDeque<f32>>>,
}

impl SourceQueue {
    pub fn new(track: Track) -> Self {
        Self { track, buf: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_QUEUE_SAMPLES))) }
    }

    /// Append interleaved stereo samples, dropping the oldest if the mixer is behind.
    pub fn push(&self, samples: &[f32]) {
        let mut q = self.buf.lock().expect("audio queue poisoned");
        q.extend(samples.iter().copied());
        let excess = q.len().saturating_sub(MAX_QUEUE_SAMPLES);
        if excess > 0 {
            q.drain(..excess + excess % 2);
        }
    }

    fn take_into(&self, out: &mut [f32]) {
        let mut q = self.buf.lock().expect("audio queue poisoned");
        let n = out.len().min(q.len());
        for (o, s) in out.iter_mut().zip(q.drain(..n)) {
            *o += s;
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
    /// Registered capture queues; sources can come and go while running.
    pub sources: Mutex<Vec<SourceQueue>>,
}

impl MixerControls {
    pub fn new(mic_muted: bool, mic_gain_db: f32) -> Arc<Self> {
        Arc::new(Self {
            mic_muted: AtomicBool::new(mic_muted),
            mic_gain_milli: std::sync::atomic::AtomicU32::new((db_to_linear(mic_gain_db) * 1000.0) as u32),
            metering: AtomicBool::new(true),
            noise_suppression: AtomicBool::new(false),
            gate_micro: std::sync::atomic::AtomicU32::new(0),
            sources: Mutex::new(Vec::new()),
        })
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
    pub tracks: Vec<Track>,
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
    for &t in &cfg.tracks {
        let enc = AudioEncoder::open(t as u8, t.title(), cfg.bitrate_kbps, cfg.opus).map_err(|e| format!("{} track: {e}", t.title()))?;
        encoders.push((t, enc));
    }
    let infos = encoders.iter().map(|(t, e)| (*t as u8, e.stream_info())).collect();

    std::thread::Builder::new()
        .name("cinder-mixer".into())
        .spawn(move || {
            let mut denoise: Option<Denoiser> = None;
            let n = CHUNK_FRAMES * 2;
            let mut game = vec![0f32; n];
            let mut mic = vec![0f32; n];
            let mut comms = vec![0f32; n];
            let mut master = vec![0f32; n];
            // Meter accumulators: peak and sum of squares per track, plus
            // the raw mic input; sent about 33 times a second.
            let mut peaks = [0f32; 5];
            let mut squares = [0f64; 5];
            let mut metered: usize = 0;
            let mut chunks: u64 = 0;
            let start = Instant::now();
            let start_us = epoch.elapsed().as_micros() as i64;
            while !stop.load(Ordering::Relaxed) {
                // Pace on the wall clock so audio and video share one timeline.
                let due = start + Duration::from_micros(chunks * 10_000);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));

                for b in [&mut game, &mut mic, &mut comms] {
                    b.iter_mut().for_each(|s| *s = 0.0);
                }
                for q in controls.sources.lock().expect("sources poisoned").iter() {
                    match q.track {
                        Track::Game => q.take_into(&mut game),
                        Track::Mic => q.take_into(&mut mic),
                        Track::Comms => q.take_into(&mut comms),
                        Track::Master => {}
                    }
                }
                let metering = controls.metering.load(Ordering::Relaxed);
                let g = controls.mic_gain_milli.load(Ordering::Relaxed) as f32 / 1000.0;
                if metering {
                    // The mic as it arrives (after gain), so the gate can be
                    // set by eye even while muted or gated.
                    let (p, sq) = mic.iter().fold((0f32, 0f64), |(p, sq), s| {
                        let v = s * g;
                        (p.max(v.abs()), sq + (v as f64) * (v as f64))
                    });
                    peaks[4] = peaks[4].max(p.min(1.0));
                    squares[4] += sq;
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
                for i in 0..n {
                    master[i] = (game[i] + mic[i] + comms[i]).clamp(-1.0, 1.0);
                }

                let pts_us = start_us + (chunks as i64) * 10_000;
                let mut packets = Vec::new();
                for (t, enc) in encoders.iter_mut() {
                    let buf = match t {
                        Track::Master => &master,
                        Track::Game => &game,
                        Track::Mic => &mic,
                        Track::Comms => &comms,
                    };
                    match enc.push(buf, pts_us) {
                        Ok(p) => packets.extend(p),
                        Err(e) => tracing::warn!("audio encode {}: {e}", t.title()),
                    }
                }
                if !packets.is_empty() && tx.send(EngineMsg::Packets(crate::engine::Producer::Audio(generation), packets)).is_err() {
                    break;
                }

                if metering {
                    for (i, b) in [&master, &game, &mic, &comms].into_iter().enumerate() {
                        let (p, sq) = b.iter().fold((0f32, 0f64), |(p, sq), s| (p.max(s.abs()), sq + (*s as f64) * (*s as f64)));
                        peaks[i] = peaks[i].max(p.min(1.0));
                        squares[i] += sq;
                    }
                    metered += n;
                    // ~33 updates a second is plenty for meters.
                    if chunks.is_multiple_of(3) && metered > 0 {
                        let level = |i: usize| crate::protocol::Level { peak: peaks[i], rms: ((squares[i] / metered as f64).sqrt() as f32).min(1.0) };
                        let levels = crate::protocol::TrackLevels { tracks: [level(0), level(1), level(2), level(3)], mic_input: level(4) };
                        let _ = tx.send(EngineMsg::Levels(levels));
                        peaks = [0.0; 5];
                        squares = [0.0; 5];
                        metered = 0;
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
    fn denoiser_keeps_length() {
        let mut d = Denoiser::new();
        let mut buf = vec![0.1f32; CHUNK_FRAMES * 2];
        d.process(&mut buf);
        assert_eq!(buf.len(), CHUNK_FRAMES * 2);
    }
}

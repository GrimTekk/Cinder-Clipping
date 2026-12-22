//! Sound for the Editor's preview.
//!
//! While the preview plays, a mixer thread decodes the timeline's audio,
//! mixes it the way a single-track export would (see
//! [`Timeline::mix_lanes`]: the separate tracks, never Master on top of
//! them), applies lane mutes, solos, volumes, balance and sync offsets and
//! the music lane, keeps the
//! pitch at other speeds with FFmpeg's `atempo`, and feeds a PipeWire
//! playback stream.
//!
//! Mutes, solos, volumes and balance are read from a [`LiveMix`] every
//! block (~21 ms), so moving a fader is heard at once while playing; every
//! lane is decoded even when silent, so unmuting is instant too.
//!
//! Audio and video share one start time, so they stay in step; the output
//! buffer is a quarter of a second, which also bounds memory and lets a stop
//! or seek silence it straight away.

use super::ffmpeg::{self, format::Sample, software::resampling, ChannelLayout};
use super::player::Segment;
use super::video_enc::EncodeError;
use cinder_core::pieces::Env;
use cinder_core::timeline::{atempo_chain, mix_lanes_of, Timeline};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// Mixed in blocks of this many frames (~21 ms).
const BLOCK: usize = 1024;
/// At most this much is queued for the sound card (~250 ms).
const RING_FRAMES: usize = RATE as usize / 4;
/// How far ahead of the picture the sound is written, to cover the time
/// PipeWire takes to play it.
pub const OUTPUT_LATENCY: Duration = Duration::from_millis(30);

/// What the preview should sound like: which lanes and music to decode,
/// taken when playback starts, and the live mixer settings.
#[derive(Debug, Clone)]
pub struct AudioPlan {
    /// Audio stream indexes (counting audio streams only) to decode: every
    /// lane, so muting and soloing never need a restart.
    pub lanes: Vec<usize>,
    /// Each lane's sync offset in seconds (positive plays it later).
    pub offsets: Vec<f64>,
    pub music: Vec<MusicClip>,
    pub volume: f32,
    /// Gains, read every block.
    pub live: Arc<LiveMix>,
}

/// The lanes of one clip whose sound was cut up, each with its shape.
pub type CutLanes = Vec<(usize, Vec<Env>)>;

/// Linear gains the mixer applies, changeable while it plays.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MixParams {
    /// Per lane: (left, right). Zero for lanes left out of the mix.
    pub lanes: Vec<(f32, f32)>,
    /// Per music clip id: its gain (zero when the music lane is silent).
    pub music: Vec<(u64, f32)>,
    /// Per clip, in order: the lanes whose sound was cut up, and how.
    pub pieces: Arc<Vec<CutLanes>>,
}

impl MixParams {
    /// The preview's mix of `tl`: the single-track mix rule with solo
    /// honoured, lane volume and balance, and the music lane.
    pub fn of(tl: &Timeline) -> Self {
        // Soloing only the music leaves the tracks out as well.
        let only_music = tl.music_lane.solo && !tl.lanes.iter().any(|l| l.solo);
        let mix = if only_music { Vec::new() } else { mix_lanes_of(&tl.lanes, true) };
        let lanes = tl
            .lanes
            .iter()
            .enumerate()
            .map(|(k, l)| {
                if mix.contains(&k) {
                    let g = db(l.gain_db);
                    let (a, b) = l.balance_gains();
                    (g * a, g * b)
                } else {
                    (0.0, 0.0)
                }
            })
            .collect();
        let audible = tl.music_audible(true);
        let music = tl.music.iter().map(|m| (m.id, if audible { db(m.gain_db + tl.music_lane.gain_db) } else { 0.0 })).collect();
        let pieces = Arc::new(tl.clips.iter().map(|c| c.pieces.keys().filter_map(|&k| Some((k, c.envelope(k)?))).collect()).collect());
        Self { lanes, music, pieces }
    }

    fn lane(&self, k: usize) -> (f32, f32) {
        self.lanes.get(k).copied().unwrap_or((0.0, 0.0))
    }

    /// How lane `k` is shaped under clip `clip`, when it is.
    fn shape(&self, clip: usize, k: usize) -> Option<&[Env]> {
        self.pieces.get(clip)?.iter().find(|(l, _)| *l == k).map(|(_, e)| e.as_slice())
    }

    fn music(&self, id: u64) -> f32 {
        self.music.iter().find(|(i, _)| *i == id).map(|(_, g)| *g).unwrap_or(0.0)
    }
}

/// Mixer settings shared between the Editor and a playing preview.
#[derive(Debug, Default)]
pub struct LiveMix(Mutex<MixParams>);

impl LiveMix {
    pub fn new(p: MixParams) -> Arc<Self> {
        Arc::new(Self(Mutex::new(p)))
    }
    /// Change the mix; the preview hears it within one block.
    pub fn set(&self, p: MixParams) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = p;
    }
    pub fn get(&self) -> MixParams {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MusicClip {
    pub id: u64,
    pub path: PathBuf,
    pub in_s: f64,
    pub out_s: f64,
    /// Timeline start.
    pub at: f64,
}

fn db(g: f32) -> f32 {
    10f32.powf(g / 20.0)
}

impl AudioPlan {
    /// A plan with its own live mix.
    pub fn of(tl: &Timeline, volume: f32) -> Self {
        Self::with_live(tl, volume, LiveMix::new(MixParams::of(tl)))
    }

    /// A plan that follows `live`, which is set to `tl`'s mix now.
    pub fn with_live(tl: &Timeline, volume: f32, live: Arc<LiveMix>) -> Self {
        live.set(MixParams::of(tl));
        let lanes = (0..tl.lanes.len()).collect();
        let offsets = tl.lanes.iter().map(|l| l.offset_ms as f64 / 1000.0).collect();
        let music = tl.music.iter().map(|m| MusicClip { id: m.id, path: m.source.clone(), in_s: m.in_s, out_s: m.out_s, at: m.at }).collect();
        Self { lanes, offsets, music, volume, live }
    }
}

// ---- output ---------------------------------------------------------------------

struct Ring {
    buf: Mutex<VecDeque<f32>>,
    space: Condvar,
}

/// A PipeWire playback stream fed from a small ring buffer.
/// Listening volume of the preview (0..=1, as f32 bits). Applied at the
/// output, so moving the slider or muting is heard at once.
static LISTEN_GAIN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// Set how loud the preview plays: 0 is silent, 1 is as exported.
pub fn set_listen_gain(gain: f32) {
    LISTEN_GAIN.store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

fn listen_gain() -> f32 {
    f32::from_bits(LISTEN_GAIN.load(Ordering::Relaxed))
}

pub struct AudioOut {
    ring: Arc<Ring>,
    stop: Arc<AtomicBool>,
}

impl AudioOut {
    /// Open the stream; `None` without PipeWire (the preview is then silent).
    pub fn open() -> Option<Self> {
        Self::open_as(Output::Preview)
    }

    fn open_as(kind: Output) -> Option<Self> {
        let ring = Arc::new(Ring { buf: Mutex::new(VecDeque::with_capacity(RING_FRAMES * CHANNELS)), space: Condvar::new() });
        let stop = Arc::new(AtomicBool::new(false));
        let (r, s) = (ring.clone(), stop.clone());
        let (ok_tx, ok_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("cinder-preview-out".into())
            .spawn(move || {
                if let Err(e) = playback(r, s, ok_tx.clone(), kind) {
                    tracing::warn!("preview sound unavailable: {e}");
                    let _ = ok_tx.send(false);
                }
            })
            .ok()?;
        ok_rx.recv_timeout(Duration::from_secs(3)).unwrap_or(false).then_some(Self { ring, stop })
    }

    /// Queue samples, waiting while the ring is full. Returns false if
    /// `cancel` was set while waiting.
    fn push(&self, samples: &[f32], cancel: &AtomicBool) -> bool {
        let mut q = self.ring.buf.lock().expect("ring poisoned");
        while q.len() + samples.len() > RING_FRAMES * CHANNELS {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            q = self.ring.space.wait_timeout(q, Duration::from_millis(20)).expect("ring poisoned").0;
        }
        q.extend(samples.iter().copied());
        true
    }

    /// Silence at once (stop or seek).
    pub fn clear(&self) {
        self.ring.buf.lock().expect("ring poisoned").clear();
        self.ring.space.notify_all();
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.ring.space.notify_all();
    }
}

/// What a playback stream is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Output {
    /// The Editor's preview, at the listening volume.
    Preview,
    /// A short sound cue (clip saved), at full level.
    Cue,
}

fn playback(ring: Arc<Ring>, stop: Arc<AtomicBool>, ready: std::sync::mpsc::Sender<bool>, kind: Output) -> Result<(), pipewire::Error> {
    use pipewire as pw;
    use pw::spa;
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let (name, role, description) = match kind {
        Output::Preview => ("cinder-editor-preview", "Movie", "Cinder editor preview"),
        Output::Cue => ("cinder-sound-cue", "Notification", "Cinder sounds"),
    };
    let stream = pw::stream::StreamRc::new(
        core.clone(),
        name,
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => role,
            *pw::keys::APP_NAME => cinder_core::brand::APP_DISPLAY_NAME,
            *pw::keys::NODE_NAME => name,
            *pw::keys::NODE_DESCRIPTION => description,
            *pw::keys::NODE_LATENCY => "1024/48000",
        },
    )?;
    let r = ring.clone();
    let level = move || if kind == Output::Preview { listen_gain() } else { 1.0 };
    let mut gain = level();
    let _listener = stream
        .add_local_listener_with_user_data(())
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let requested = buffer.requested() as usize;
            let datas = buffer.datas_mut();
            let Some(d) = datas.first_mut() else { return };
            let frames = {
                let Some(bytes) = d.data() else { return };
                let cap = bytes.len() / (CHANNELS * 4);
                let frames = if requested > 0 { requested.min(cap) } else { cap.min(BLOCK) };
                let mut q = r.buf.lock().expect("ring poisoned");
                // Glide to the listening volume over the block: no clicks.
                let target = level();
                let step = (target - gain) / frames.max(1) as f32;
                for (i, out) in bytes[..frames * CHANNELS * 4].chunks_exact_mut(4).enumerate() {
                    if i % CHANNELS == 0 {
                        gain += step;
                    }
                    // Silence if the mixer is behind or stopped.
                    let v = if i < q.len() { q[i] * gain } else { 0.0 };
                    out.copy_from_slice(&v.to_le_bytes());
                }
                gain = target;
                let used = (frames * CHANNELS).min(q.len());
                q.drain(..used);
                r.space.notify_all();
                frames
            };
            let chunk = d.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = (CHANNELS * 4) as i32;
            *chunk.size_mut() = (frames * CHANNELS * 4) as u32;
        })
        .register()?;
    let values = crate::audio::pipewire_capture::audio_params();
    let mut params = [spa::pod::Pod::from_bytes(&values).ok_or(pw::Error::CreationFailed)?];
    stream.connect(
        spa::utils::Direction::Output,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    )?;
    let _ = ready.send(true);
    let ml = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop.load(Ordering::Relaxed) {
            ml.quit();
        }
    });
    timer.update_timer(Some(Duration::from_millis(100)), Some(Duration::from_millis(100))).into_result()?;
    mainloop.run();
    Ok(())
}

// ---- sound cues -------------------------------------------------------------------

/// A short sound Cinder plays to confirm something happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// A clip was saved.
    Saved,
}

/// A picked sound file plays for at most this long, so a whole song can't
/// run over the game.
pub const CUE_MAX: Duration = Duration::from_secs(4);

/// The built-in sounds, synthesised: two rising notes for a save.
/// 48 kHz stereo f32.
pub fn synth_cue(cue: Cue) -> Vec<f32> {
    let notes: &[(f32, f32, f32)] = match cue {
        // (start s, frequency, length s)
        Cue::Saved => &[(0.0, 880.0, 0.32), (0.09, 1318.5, 0.42)],
    };
    let total = notes.iter().map(|(at, _, len)| at + len).fold(0.0, f32::max);
    let frames = (total * RATE as f32) as usize;
    let mut out = vec![0.0f32; frames * CHANNELS];
    for &(at, freq, len) in notes {
        let start = (at * RATE as f32) as usize;
        let n = (len * RATE as f32) as usize;
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            // Quick attack, bell-like decay, a touch of the octave above.
            let env = (t / 0.004).min(1.0) * (-t * 9.0).exp() * (1.0 - i as f32 / n as f32).min(1.0);
            let v = 0.22 * env * ((std::f32::consts::TAU * freq * t).sin() + 0.25 * (std::f32::consts::TAU * freq * 2.0 * t).sin());
            if let Some(slot) = out.get_mut((start + i) * CHANNELS..(start + i) * CHANNELS + CHANNELS) {
                for s in slot {
                    *s += v;
                }
            }
        }
    }
    out
}

/// Decode the first [`CUE_MAX`] of an audio file as 48 kHz stereo f32,
/// fading out over the last 150 ms when it is cut short.
pub fn decode_cue(path: &Path) -> Result<Vec<f32>, String> {
    let mut r = Reader::open(path, 0, 0.0, CUE_MAX.as_secs_f64()).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    loop {
        let block = r.read(BLOCK).map_err(|e| e.to_string())?;
        if block.is_empty() {
            break;
        }
        out.extend(block);
    }
    if out.is_empty() {
        return Err("the file has no sound".into());
    }
    let frames = out.len() / CHANNELS;
    if frames as f64 >= CUE_MAX.as_secs_f64() * RATE as f64 - 1.0 {
        let fade = (RATE as usize * 15 / 100).min(frames);
        for f in 0..fade {
            let g = 1.0 - f as f32 / fade as f32;
            let i = (frames - fade + f) * CHANNELS;
            for s in &mut out[i..i + CHANNELS] {
                *s *= g;
            }
        }
    }
    Ok(out)
}

/// Check that a file can be used as a cue; returns its playing length.
pub fn check_cue(path: &Path) -> Result<Duration, String> {
    decode_cue(path).map(|s| Duration::from_secs_f64((s.len() / CHANNELS) as f64 / RATE as f64))
}

/// Play a cue in the background: `file` if given and playable, else the
/// built-in sound, at `volume` (0 to 1). Never blocks; silent without
/// PipeWire.
pub fn play_cue(cue: Cue, file: Option<PathBuf>, volume: f32) {
    let volume = volume.clamp(0.0, 1.0);
    if volume <= 0.0 {
        return;
    }
    let _ = std::thread::Builder::new().name("cinder-cue".into()).spawn(move || {
        let mut samples = match file.as_deref().map(decode_cue) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                tracing::warn!("save sound unusable ({e}); playing the built-in one");
                synth_cue(cue)
            }
            None => synth_cue(cue),
        };
        for s in &mut samples {
            *s = (*s * volume).clamp(-1.0, 1.0);
        }
        let Some(out) = AudioOut::open_as(Output::Cue) else { return };
        let never = AtomicBool::new(false);
        for chunk in samples.chunks(BLOCK * CHANNELS) {
            out.push(chunk, &never);
        }
        // Let the last of it play before the stream closes.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !out.ring.buf.lock().expect("ring poisoned").is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(120));
    });
}

// ---- reading one audio stream ------------------------------------------------------

/// Decodes one audio stream of a file from `start` to `end` (source seconds)
/// as 48 kHz stereo f32.
struct Reader {
    input: ffmpeg::format::context::Input,
    stream: usize,
    tb: f64,
    decoder: ffmpeg::decoder::Audio,
    resampler: Option<(resampling::Context, (Sample, u32, i32))>,
    buf: VecDeque<f32>,
    /// Frames to drop before `start` (known once the first frame arrives).
    skip: Option<u64>,
    start: f64,
    /// Frames still to deliver before `end`.
    left: u64,
    eof: bool,
}

impl Reader {
    fn open(path: &Path, nth_audio: usize, start: f64, end: f64) -> Result<Self, EncodeError> {
        let mut input = ffmpeg::format::input(path)?;
        let stream = input
            .streams()
            .filter(|s| s.parameters().medium() == ffmpeg::media::Type::Audio)
            .nth(nth_audio)
            .ok_or_else(|| EncodeError::Other(format!("no audio track {}", nth_audio + 1)))?;
        let index = stream.index();
        let tb = f64::from(stream.time_base());
        let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?.decoder().audio()?;
        // A little early: a track's first packet after a keyframe can begin
        // just past it.
        let ts = ((start - 0.1).max(0.0) * 1e6) as i64;
        let _ = input.seek(ts, ..ts + 1);
        Ok(Self { input, stream: index, tb, decoder, resampler: None, buf: VecDeque::new(), skip: None, start, left: ((end - start).max(0.0) * RATE as f64) as u64, eof: false })
    }

    /// Start with this many frames of silence (a lane moved later than
    /// the start of its file).
    fn lead(&mut self, frames: usize) {
        self.buf.extend(std::iter::repeat_n(0.0, frames * CHANNELS));
        self.left += frames as u64;
    }

    /// Up to `frames` frames (fewer only at the end).
    fn read(&mut self, frames: usize) -> Result<Vec<f32>, EncodeError> {
        let want = (frames as u64).min(self.left) as usize * CHANNELS;
        while self.buf.len() < want && !self.eof {
            self.decode_some()?;
        }
        let n = want.min(self.buf.len());
        self.left -= (n / CHANNELS) as u64;
        Ok(self.buf.drain(..n).collect())
    }

    fn decode_some(&mut self) -> Result<(), EncodeError> {
        let mut frame = ffmpeg::frame::Audio::empty();
        if self.decoder.receive_frame(&mut frame).is_ok() {
            return self.take(&frame);
        }
        let mut packet = ffmpeg::Packet::empty();
        match packet.read(&mut self.input) {
            Ok(()) => {
                if packet.stream() == self.stream {
                    let _ = self.decoder.send_packet(&packet);
                }
                Ok(())
            }
            Err(ffmpeg::Error::Eof) => {
                let _ = self.decoder.send_eof();
                while self.decoder.receive_frame(&mut frame).is_ok() {
                    self.take(&frame)?;
                }
                // What the resampler still holds.
                while let Some((r, _)) = &mut self.resampler {
                    let mut out = ffmpeg::frame::Audio::new(Sample::F32(ffmpeg::format::sample::Type::Packed), BLOCK, ChannelLayout::STEREO);
                    if r.flush(&mut out).is_err() || out.samples() == 0 {
                        break;
                    }
                    self.keep(&out);
                }
                self.eof = true;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    fn take(&mut self, frame: &ffmpeg::frame::Audio) -> Result<(), EncodeError> {
        if frame.samples() == 0 {
            return Ok(());
        }
        let layout = if frame.channel_layout().is_empty() { ChannelLayout::default(frame.channels() as i32) } else { frame.channel_layout() };
        let key = (frame.format(), frame.rate(), frame.channels() as i32);
        if self.resampler.as_ref().is_none_or(|(_, k)| *k != key) {
            let r = resampling::Context::get(frame.format(), layout, frame.rate(), Sample::F32(ffmpeg::format::sample::Type::Packed), ChannelLayout::STEREO, RATE)?;
            self.resampler = Some((r, key));
        }
        let (r, _) = self.resampler.as_mut().expect("set above");
        // Room for all of it: at another rate there are more samples out
        // than in, and any that don't fit would pile up in the resampler.
        let room = (frame.samples() as u64 * RATE as u64 / frame.rate().max(1) as u64) as usize + 256;
        let mut out = ffmpeg::frame::Audio::new(Sample::F32(ffmpeg::format::sample::Type::Packed), room, ChannelLayout::STEREO);
        let mut f = frame.clone();
        f.set_channel_layout(layout);
        r.run(&f, &mut out)?;
        if self.skip.is_none() {
            // Seeking lands on the packet before `start`; drop up to it.
            let t = frame.pts().map(|p| p as f64 * self.tb).unwrap_or(self.start);
            self.skip = Some(((self.start - t).max(0.0) * RATE as f64) as u64 * CHANNELS as u64);
            // Or the track begins after `start`: silence up to there.
            self.buf.extend(std::iter::repeat_n(0.0, ((t - self.start).max(0.0) * RATE as f64) as usize * CHANNELS));
        }
        self.keep(&out);
        Ok(())
    }

    /// Queue what is after `start`.
    fn keep(&mut self, out: &ffmpeg::frame::Audio) {
        let n = out.samples() * CHANNELS;
        let data = out.data(0);
        let samples = data[..(n * 4).min(data.len())].chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]));
        let mut none = 0;
        let skip = self.skip.as_mut().unwrap_or(&mut none);
        for v in samples {
            if *skip > 0 {
                *skip -= 1;
            } else {
                self.buf.push_back(v);
            }
        }
    }
}

// ---- tempo -----------------------------------------------------------------------

/// Speed change with the pitch kept (FFmpeg `atempo`).
struct Tempo {
    graph: ffmpeg::filter::Graph,
    pts: i64,
}

impl Tempo {
    fn new(speed: f64) -> Result<Self, EncodeError> {
        let mut graph = ffmpeg::filter::Graph::new();
        let find = |n: &str| ffmpeg::filter::find(n).ok_or_else(|| EncodeError::Other(format!("FFmpeg has no {n} filter")));
        graph.add(&find("abuffer")?, "in", &format!("time_base=1/{RATE}:sample_rate={RATE}:sample_fmt=flt:channel_layout=stereo"))?;
        graph.add(&find("abuffersink")?, "out", "")?;
        let mut chain: Vec<String> = atempo_chain(speed).iter().map(|t| format!("atempo={t:.6}")).collect();
        chain.push(format!("aformat=sample_fmts=flt:sample_rates={RATE}:channel_layouts=stereo"));
        graph.output("in", 0)?.input("out", 0)?.parse(&chain.join(","))?;
        graph.validate()?;
        Ok(Self { graph, pts: 0 })
    }

    fn push(&mut self, samples: &[f32], out: &mut VecDeque<f32>) -> Result<(), EncodeError> {
        let n = samples.len() / CHANNELS;
        if n > 0 {
            let mut f = ffmpeg::frame::Audio::new(Sample::F32(ffmpeg::format::sample::Type::Packed), n, ChannelLayout::STEREO);
            f.set_rate(RATE);
            f.set_pts(Some(self.pts));
            self.pts += n as i64;
            for (dst, v) in f.data_mut(0).chunks_exact_mut(4).zip(samples) {
                dst.copy_from_slice(&v.to_ne_bytes());
            }
            self.graph.get("in").expect("source").source().add(&f)?;
        }
        let mut o = ffmpeg::frame::Audio::empty();
        while self.graph.get("out").expect("sink").sink().frame(&mut o).is_ok() {
            let k = o.samples() * CHANNELS;
            out.extend(o.data(0)[..k * 4].chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]])));
        }
        Ok(())
    }
}

// ---- the timeline mixer ----------------------------------------------------------

/// One clip's audio: every lane, mixed with the live gains, at the clip's
/// speed.
struct ClipVoice {
    /// Its place among the clips.
    clip: usize,
    /// (lane, its reader, the time in the file it started at).
    readers: Vec<(usize, Reader, f64)>,
    /// Frames read from every reader.
    read: u64,
    tempo: Option<Tempo>,
    out: VecDeque<f32>,
}

impl ClipVoice {
    /// From timeline time `from`, which is before the clip's own start when
    /// it comes in under a transition.
    fn open(clip: usize, seg: &Segment, plan: &AudioPlan, from: f64) -> Self {
        let src_from = seg.in_s + (from - seg.start) * seg.speed;
        let src_to = seg.out_s + seg.tail * seg.speed;
        let readers = plan
            .lanes
            .iter()
            .filter_map(|&k| {
                // A later lane reads from further back in its source.
                let shift = plan.offsets.get(k).copied().unwrap_or(0.0) * seg.speed;
                let start = src_from - shift;
                let lead = ((-start).max(0.0) * RATE as f64) as usize;
                Reader::open(&seg.path, k, start.max(0.0), (src_to - shift).max(0.0)).ok().map(|mut r| {
                    r.lead(lead);
                    (k, r, start)
                })
            })
            .collect();
        let tempo = if (seg.speed - 1.0).abs() > 1e-6 {
            Tempo::new(seg.speed).inspect_err(|e| tracing::warn!("preview speed audio: {e}")).ok()
        } else {
            None
        };
        Self { clip, readers, read: 0, tempo, out: VecDeque::new() }
    }

    /// Exactly `frames` frames of this clip (silence where it has none).
    fn read(&mut self, frames: usize, params: &MixParams) -> Vec<f32> {
        let want = frames * CHANNELS;
        let mut guard = 0;
        while self.out.len() < want && guard < 64 {
            guard += 1;
            // Source frames needed for `frames` output frames at this speed.
            let src = BLOCK.max(frames);
            let mut mix = vec![0f32; src * CHANNELS];
            let mut got = 0;
            for (k, r, start) in &mut self.readers {
                // Read even silent lanes, so they stay in step for unmuting.
                if let Ok(s) = r.read(src) {
                    got = got.max(s.len());
                    let (gl, gr) = params.lane(*k);
                    if gl == 0.0 && gr == 0.0 {
                        continue;
                    }
                    let shape = params.shape(self.clip, *k);
                    let t0 = *start + self.read as f64 / RATE as f64;
                    for (i, (pair, v)) in mix.chunks_exact_mut(2).zip(s.chunks_exact(2)).enumerate() {
                        let g = shape.map_or(1.0, |e| e.iter().map(|p| p.at(t0 + i as f64 / RATE as f64)).sum::<f32>());
                        pair[0] += v[0] * gl * g;
                        pair[1] += v[1] * gr * g;
                    }
                }
            }
            self.read += src as u64;
            mix.truncate(got);
            if got == 0 {
                break; // all sources finished
            }
            match &mut self.tempo {
                Some(t) => {
                    if t.push(&mix, &mut self.out).is_err() {
                        self.tempo = None;
                    }
                }
                None => self.out.extend(mix),
            }
        }
        let mut v: Vec<f32> = self.out.drain(..want.min(self.out.len())).collect();
        v.resize(want, 0.0);
        v
    }
}

struct MusicVoice {
    reader: Option<Reader>,
    clip: MusicClip,
}

/// Produces the timeline's mixed sound, block by block, from a start time.
pub struct TimelineMixer {
    plan: Arc<AudioPlan>,
    segments: Arc<Vec<Segment>>,
    /// The clips sounding now, by index: two under a transition.
    voices: Vec<(usize, ClipVoice)>,
    music: Vec<MusicVoice>,
    from: f64,
    /// Frames mixed since `from`.
    done: u64,
    t: f64,
    end: f64,
}

impl TimelineMixer {
    pub fn new(plan: Arc<AudioPlan>, segments: Arc<Vec<Segment>>, from: f64) -> Self {
        super::init();
        let video_end = segments.iter().map(|s| s.start + (s.out_s - s.in_s) / s.speed).fold(0.0, f64::max);
        let music_end = plan.music.iter().map(|m| m.at + (m.out_s - m.in_s)).fold(0.0, f64::max);
        // The preview stops with the picture, like the export.
        let end = if video_end > 0.0 { video_end } else { music_end };
        let music = plan.music.iter().map(|m| MusicVoice { reader: None, clip: m.clone() }).collect();
        Self { plan, segments, voices: Vec::new(), music, from, done: 0, t: from, end }
    }

    /// The next block of interleaved stereo samples, or None at the end.
    pub fn next_block(&mut self) -> Option<Vec<f32>> {
        if self.t >= self.end - 1e-6 {
            return None;
        }
        let frames = BLOCK.min((((self.end - self.t) * RATE as f64).ceil() as usize).max(1));
        let mut block = vec![0f32; frames * CHANNELS];
        let params = self.plan.live.get();

        // The clips heard in this block, each to the sample: one, or two
        // fading into each other. Files are opened as their clip begins.
        let sample = |t: f64| ((t - self.from) * RATE as f64).round().max(0.0) as u64;
        let (first, last) = (self.done, self.done + frames as u64);
        for (i, seg) in self.segments.iter().enumerate() {
            let (a, b) = (sample(seg.first()), sample(seg.last()));
            if b <= first || a >= last || a >= b {
                continue;
            }
            let (a, b) = (a.max(first), b.min(last));
            let k = match self.voices.iter().position(|v| v.0 == i) {
                Some(k) => k,
                None => {
                    self.voices.push((i, ClipVoice::open(i, seg, &self.plan, self.from + a as f64 / RATE as f64)));
                    self.voices.len() - 1
                }
            };
            let sound = self.voices[k].1.read((b - a) as usize, &params);
            let leave = self.segments.get(i + 1).and_then(|n| n.enter);
            let at = (a - first) as usize;
            for (f, (out, v)) in block[at * CHANNELS..].as_chunks_mut::<CHANNELS>().0.iter_mut().zip(sound.as_chunks::<CHANNELS>().0).enumerate() {
                let t = self.from + (a + f as u64) as f64 / RATE as f64;
                // Equal power, like the export's `acrossfade`.
                let mut g = 1.0f32;
                if let Some(e) = seg.enter.filter(|e| t < e.end) {
                    g *= (e.progress(t) * std::f64::consts::FRAC_PI_2).sin() as f32;
                }
                if let Some(e) = leave.filter(|e| t >= e.start) {
                    g *= (e.progress(t) * std::f64::consts::FRAC_PI_2).cos() as f32;
                }
                for (o, v) in out.iter_mut().zip(v) {
                    *o += v * g;
                }
            }
        }
        // Clips that are over: close their files.
        self.voices.retain(|(i, _)| sample(self.segments[*i].last()) > last);
        self.done = last;

        // Music clips that overlap this block.
        let (t0, t1) = (self.t, self.t + frames as f64 / RATE as f64);
        for m in &mut self.music {
            let c = &m.clip;
            let (a, b) = (c.at, c.at + (c.out_s - c.in_s));
            if b <= t0 || a >= t1 {
                if b <= t0 {
                    m.reader = None; // finished: free it
                }
                continue;
            }
            let skip = ((a - t0).max(0.0) * RATE as f64) as usize;
            if m.reader.is_none() {
                m.reader = Reader::open(&c.path, 0, c.in_s + (t0 - a).max(0.0), c.out_s).ok();
            }
            let gain = params.music(c.id);
            if let Some(r) = m.reader.as_mut()
                && let Ok(s) = r.read(frames.saturating_sub(skip)) {
                    for (bv, v) in block[skip * CHANNELS..].iter_mut().zip(s) {
                        *bv += v * gain;
                    }
                }
        }

        for v in &mut block {
            *v = (*v * self.plan.volume).clamp(-1.0, 1.0);
        }
        self.t = self.from + self.done as f64 / RATE as f64;
        Some(block)
    }
}

/// Mix the timeline from `from` into `out` until it ends or `cancel` is set.
/// Nothing is written before `start` minus the output latency, so sound and
/// picture begin together.
pub fn run(plan: Arc<AudioPlan>, segments: Arc<Vec<Segment>>, from: f64, start: Instant, out: Arc<AudioOut>, cancel: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new().name("cinder-preview-mix".into()).spawn(move || {
        let mut mixer = TimelineMixer::new(plan, segments, from);
        // Opening the files took a moment; if the picture has already
        // started, begin the sound where the picture is.
        let behind = Instant::now().saturating_duration_since(start);
        if !behind.is_zero() {
            mixer = TimelineMixer::new(mixer.plan.clone(), mixer.segments.clone(), from + behind.as_secs_f64() + OUTPUT_LATENCY.as_secs_f64());
        }
        let mut started = false;
        while !cancel.load(Ordering::Relaxed) {
            let Some(block) = mixer.next_block() else { break };
            if !started {
                started = true;
                let at = start.checked_sub(OUTPUT_LATENCY).unwrap_or(start);
                while Instant::now() < at && !cancel.load(Ordering::Relaxed) {
                    std::thread::sleep((at - Instant::now()).min(Duration::from_millis(5)));
                }
            }
            if !out.push(&block, &cancel) {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_cues_are_short_and_never_clip() {
        let cue = Cue::Saved;
        let s = synth_cue(cue);
        let secs = (s.len() / CHANNELS) as f32 / RATE as f32;
        assert!(secs > 0.05 && secs < 1.0, "{cue:?} lasts {secs}s");
        assert!(s.iter().all(|v| v.abs() < 1.0));
        assert!(s.iter().any(|v| v.abs() > 0.05), "{cue:?} is audible");
    }

    #[test]
    fn files_that_are_not_audio_are_refused() {
        assert!(check_cue(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))).is_err());
        assert!(check_cue(Path::new("/nonexistent.ogg")).is_err());
    }

    #[test]
    fn plan_follows_the_mix_rule_and_music_lane() {
        let mut tl = Timeline::default();
        let id4 = tl.add_clip(PathBuf::from("a.mkv"), 10.0, 1920, 1080, 60.0, 4);
        tl.set_audio_names(id4, ["Master", "Game", "Mic", "External"].map(String::from).to_vec());
        tl.lanes[1].gain_db = -6.0;
        tl.add_music(PathBuf::from("m.ogg"), 5.0, 1.0);
        let p = AudioPlan::of(&tl, 1.0);
        // Every lane is decoded; Master is silent under its parts.
        assert_eq!(p.lanes, vec![0, 1, 2, 3]);
        let m = p.live.get();
        assert_eq!(m.lanes[0], (0.0, 0.0));
        assert!((m.lanes[1].0 - 0.501).abs() < 0.01);
        assert!(m.music[0].1 > 0.1);
        tl.music_lane.muted = true;
        assert_eq!(MixParams::of(&tl).music[0].1, 0.0);
        // Solo: only that lane, no music; balance splits left and right.
        tl.music_lane.muted = false;
        tl.lanes[2].solo = true;
        tl.lanes[2].pan = 1.0;
        let m = MixParams::of(&tl);
        assert_eq!(m.lanes[1], (0.0, 0.0));
        assert_eq!(m.lanes[2], (0.0, 1.0));
        assert_eq!(m.music[0].1, 0.0);
        // Only the music soloed: no lanes.
        tl.lanes[2].solo = false;
        tl.music_lane.solo = true;
        let m = MixParams::of(&tl);
        assert!(m.lanes.iter().all(|l| *l == (0.0, 0.0)) && m.music[0].1 > 0.1);
        tl.music_lane.solo = false;
        // Changing the live mix is seen by a plan that shares it.
        let live = LiveMix::new(MixParams::default());
        let p = AudioPlan::with_live(&tl, 1.0, live.clone());
        tl.lanes[2].solo = false;
        live.set(MixParams::of(&tl));
        assert!(p.live.get().lanes[1].0 > 0.0);
    }
}

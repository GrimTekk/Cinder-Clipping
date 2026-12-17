//! Sound for the Editor's preview.
//!
//! While the preview plays, a mixer thread decodes the timeline's audio,
//! mixes it the way a single-track export would (see
//! [`Timeline::mix_lanes`]: the separate tracks, never Master on top of
//! them), applies lane mutes and volumes and the music lane, keeps the
//! pitch at other speeds with FFmpeg's `atempo`, and feeds a PipeWire
//! playback stream.
//!
//! Audio and video share one start time, so they stay in step; the output
//! buffer is a quarter of a second, which also bounds memory and lets a stop
//! or seek silence it straight away.

use super::ffmpeg::{self, format::Sample, software::resampling, ChannelLayout};
use super::player::Segment;
use super::video_enc::EncodeError;
use cinder_core::timeline::{atempo_chain, Timeline};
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

/// What the preview should sound like: a snapshot of the timeline's audio
/// settings, taken when playback starts.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioPlan {
    /// Audio stream indexes (counting audio streams only) to mix, with
    /// their gain as a linear factor.
    pub lanes: Vec<(usize, f32)>,
    pub music: Vec<MusicClip>,
    pub volume: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MusicClip {
    pub path: PathBuf,
    pub in_s: f64,
    pub out_s: f64,
    /// Timeline start.
    pub at: f64,
    pub gain: f32,
}

fn db(g: f32) -> f32 {
    10f32.powf(g / 20.0)
}

impl AudioPlan {
    pub fn of(tl: &Timeline, volume: f32) -> Self {
        let lanes = tl.mix_lanes().into_iter().map(|k| (k, db(tl.lanes[k].gain_db))).collect();
        let music = if tl.music_lane.muted {
            Vec::new()
        } else {
            tl.music
                .iter()
                .map(|m| MusicClip { path: m.source.clone(), in_s: m.in_s, out_s: m.out_s, at: m.at, gain: db(m.gain_db + tl.music_lane.gain_db) })
                .collect()
        };
        Self { lanes, music, volume }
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
        let ring = Arc::new(Ring { buf: Mutex::new(VecDeque::with_capacity(RING_FRAMES * CHANNELS)), space: Condvar::new() });
        let stop = Arc::new(AtomicBool::new(false));
        let (r, s) = (ring.clone(), stop.clone());
        let (ok_tx, ok_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("cinder-preview-out".into())
            .spawn(move || {
                if let Err(e) = playback(r, s, ok_tx.clone()) {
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

fn playback(ring: Arc<Ring>, stop: Arc<AtomicBool>, ready: std::sync::mpsc::Sender<bool>) -> Result<(), pipewire::Error> {
    use pipewire as pw;
    use pw::spa;
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "cinder-preview",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => "Movie",
            *pw::keys::APP_NAME => cinder_core::brand::APP_DISPLAY_NAME,
            *pw::keys::NODE_NAME => "cinder-editor-preview",
            *pw::keys::NODE_DESCRIPTION => "Cinder editor preview",
            *pw::keys::NODE_LATENCY => "1024/48000",
        },
    )?;
    let r = ring.clone();
    let mut gain = listen_gain();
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
                let target = listen_gain();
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
        let ts = (start.max(0.0) * 1e6) as i64;
        let _ = input.seek(ts, ..ts + 1);
        Ok(Self { input, stream: index, tb, decoder, resampler: None, buf: VecDeque::new(), skip: None, start, left: ((end - start).max(0.0) * RATE as f64) as u64, eof: false })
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
        let mut out = ffmpeg::frame::Audio::empty();
        let mut f = frame.clone();
        f.set_channel_layout(layout);
        r.run(&f, &mut out)?;
        let n = out.samples() * CHANNELS;
        let data = out.data(0);
        let samples = data[..(n * 4).min(data.len())].chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]));
        if self.skip.is_none() {
            // Seeking lands on the packet before `start`; drop up to it.
            let t = frame.pts().map(|p| p as f64 * self.tb).unwrap_or(self.start);
            self.skip = Some(((self.start - t).max(0.0) * RATE as f64) as u64 * CHANNELS as u64);
        }
        let skip = self.skip.as_mut().expect("set above");
        for v in samples {
            if *skip > 0 {
                *skip -= 1;
            } else {
                self.buf.push_back(v);
            }
        }
        Ok(())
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

/// One clip's audio: the planned lanes, mixed, at the clip's speed.
struct ClipVoice {
    readers: Vec<(Reader, f32)>,
    tempo: Option<Tempo>,
    out: VecDeque<f32>,
    /// Timeline frames this clip still owes.
    left: u64,
}

impl ClipVoice {
    fn open(seg: &Segment, plan: &AudioPlan, from: f64) -> Self {
        let offset = (from - seg.start).max(0.0);
        let src_from = seg.in_s + offset * seg.speed;
        let readers = plan.lanes.iter().filter_map(|&(k, g)| Reader::open(&seg.path, k, src_from, seg.out_s).ok().map(|r| (r, g))).collect();
        let tempo = if (seg.speed - 1.0).abs() > 1e-6 {
            Tempo::new(seg.speed).inspect_err(|e| tracing::warn!("preview speed audio: {e}")).ok()
        } else {
            None
        };
        let len = ((seg.out_s - seg.in_s) / seg.speed - offset).max(0.0);
        Self { readers, tempo, out: VecDeque::new(), left: (len * RATE as f64).round() as u64 }
    }

    /// Exactly `frames` frames of this clip (silence where it has none).
    fn read(&mut self, frames: usize) -> Vec<f32> {
        let want = frames * CHANNELS;
        let mut guard = 0;
        while self.out.len() < want && guard < 64 {
            guard += 1;
            // Source frames needed for `frames` output frames at this speed.
            let src = BLOCK.max(frames);
            let mut mix = vec![0f32; src * CHANNELS];
            let mut got = 0;
            for (r, g) in &mut self.readers {
                if let Ok(s) = r.read(src) {
                    got = got.max(s.len());
                    for (m, v) in mix.iter_mut().zip(s) {
                        *m += v * *g;
                    }
                }
            }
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
        self.left = self.left.saturating_sub(frames as u64);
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
    seg_i: Option<usize>,
    voice: Option<ClipVoice>,
    music: Vec<MusicVoice>,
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
        let seg_i = segments.iter().position(|s| s.start + (s.out_s - s.in_s) / s.speed > from);
        let voice = seg_i.map(|i| ClipVoice::open(&segments[i], &plan, from));
        let music = plan.music.iter().map(|m| MusicVoice { reader: None, clip: m.clone() }).collect();
        Self { plan, segments, seg_i, voice, music, t: from, end }
    }

    /// The next block of interleaved stereo samples, or None at the end.
    pub fn next_block(&mut self) -> Option<Vec<f32>> {
        if self.t >= self.end - 1e-6 {
            return None;
        }
        let frames = BLOCK.min((((self.end - self.t) * RATE as f64).ceil() as usize).max(1));
        let mut block = vec![0f32; frames * CHANNELS];

        // The clip under the playhead, moving on to the next as each ends.
        let mut filled = 0;
        while filled < frames {
            let Some(v) = self.voice.as_mut() else { break };
            if v.left == 0 {
                self.seg_i = self.seg_i.map(|i| i + 1).filter(|&i| i < self.segments.len());
                self.voice = self.seg_i.map(|i| ClipVoice::open(&self.segments[i], &self.plan, self.segments[i].start));
                continue;
            }
            let n = (frames - filled).min(v.left as usize);
            for (b, s) in block[filled * CHANNELS..].iter_mut().zip(v.read(n)) {
                *b += s;
            }
            filled += n;
        }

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
            if let Some(r) = m.reader.as_mut()
                && let Ok(s) = r.read(frames.saturating_sub(skip)) {
                    for (bv, v) in block[skip * CHANNELS..].iter_mut().zip(s) {
                        *bv += v * c.gain;
                    }
                }
        }

        for v in &mut block {
            *v = (*v * self.plan.volume).clamp(-1.0, 1.0);
        }
        self.t = t1;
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
    fn plan_follows_the_mix_rule_and_music_lane() {
        let mut tl = Timeline::default();
        tl.add_clip(PathBuf::from("a.mkv"), 10.0, 1920, 1080, 60.0, 4);
        tl.lanes[1].gain_db = -6.0;
        tl.add_music(PathBuf::from("m.ogg"), 5.0, 1.0);
        let p = AudioPlan::of(&tl, 1.0);
        assert_eq!(p.lanes.iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert!((p.lanes[0].1 - 0.501).abs() < 0.01);
        assert_eq!(p.music.len(), 1);
        tl.music_lane.muted = true;
        assert!(AudioPlan::of(&tl, 1.0).music.is_empty());
    }
}

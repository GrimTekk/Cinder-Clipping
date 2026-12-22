//! Render an Editor timeline to one file.
//!
//! The whole timeline becomes a single FFmpeg filter graph: every clip is
//! cut, retimed, scaled and padded to the output size, then the clips are
//! concatenated with their audio lanes. Music is delayed into place and mixed
//! in, and motion blur, when on, averages the frames inside each output
//! frame's shutter before the frame rate drops to the output rate.
//!
//! The graph runs in the `ffmpeg` program that ships with the same FFmpeg
//! libraries Cinder links, so renders get every filter and encoder the
//! system has, and a crash in a filter cannot take the app down.

use cinder_core::config::Container;
use cinder_core::pieces::Env;
use cinder_core::timeline::{atempo_chain, AudioMode, BlurQuality, ExportCodec, ExportPreset, ExportQuality, Timeline, TransitionKind, TransitionSpan};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// A small file a render reads, and what to put in it.
type TextFile = (PathBuf, std::borrow::Cow<'static, [u8]>);

/// Everything needed to run one render.
#[derive(Debug, Clone)]
pub struct RenderPlan {
    pub args: Vec<OsString>,
    /// Length of the output, for progress.
    pub duration: f64,
    pub output: PathBuf,
    /// The filter graph on its own, for logs and tests (`copy` when the
    /// footage is copied as is).
    pub graph: String,
    /// A concat list to write before running, and remove after.
    pub concat_list: Option<(PathBuf, String)>,
    /// The keystroke overlay's subtitle script, written and removed the same way.
    pub ass_file: Option<(PathBuf, String)>,
    /// The texts' lines and fonts, in a folder of their own that is made
    /// before running and removed after.
    pub text_files: Vec<TextFile>,
}

/// Burning the keystroke overlay into an export.
pub struct Burn {
    pub overlay: cinder_core::overlay::Overlay,
    /// The accent colour for keys that are down, 0xRRGGBB.
    pub accent: u32,
    /// How each of the timeline's texts is set, in the same order.
    pub titles: Vec<Title>,
}

/// A text as the preview sets it, for the export to match.
#[derive(Debug, Clone, PartialEq)]
pub struct Title {
    pub lines: Vec<TitleLine>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TitleLine {
    pub text: String,
    /// Width of the line, in letter sizes.
    pub width: f32,
    pub font: TitleFont,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TitleFont {
    /// One that comes with Cinder: a name for it and the font file itself.
    Own(&'static str, &'static [u8]),
    /// One installed on the system, for letters Cinder's lacks.
    File(PathBuf),
}

/// Where the first line's baseline is below its top, in letter sizes, as the
/// preview sets it: Geist rises 1.005 and drops 0.295, centred in the line.
const BASELINE: f32 = (cinder_core::timeline::TextItem::LINE - 1.3) / 2.0 + 1.005;

/// Quote a value for a filter's option.
fn filter_quote(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\\', "\\\\").replace(':', "\\:").replace('\'', "'\\\\\\''"))
}

/// The filters that draw `texts` over a `w`×`h` picture, and the files they read.
fn title_filters(tl: &Timeline, titles: &[Title], w: u32, h: u32, dir: &Path) -> (Vec<String>, Vec<TextFile>) {
    use cinder_core::timeline::{TextBacking, TextItem};
    let (mut filters, mut files) = (Vec::new(), Vec::<TextFile>::new());
    for (i, (t, title)) in tl.texts.iter().zip(titles).enumerate() {
        if t.text.trim().is_empty() || t.at >= tl.duration() {
            continue;
        }
        let size = (t.size * h as f32).round().max(4.0);
        let (cx, line) = (t.x * w as f32, size * TextItem::LINE);
        let height = line * title.lines.len() as f32;
        let top = t.y * h as f32 - height / 2.0;
        let when = format!("enable='gte(t,{:.4})*lt(t,{:.4})'", t.at, t.end());
        if t.backing == TextBacking::Box {
            let bw = title.lines.iter().map(|l| l.width).fold(TextItem::MIN_WIDTH, f32::max) * size + 2.0 * TextItem::PAD_X * size;
            // Cut to the picture: drawbox can't start outside it.
            let (x0, y0) = ((cx - bw / 2.0).max(0.0), (top - TextItem::PAD_Y * size).max(0.0));
            let (x1, y1) = ((cx + bw / 2.0).min(w as f32), (top + height + TextItem::PAD_Y * size).min(h as f32));
            if x1 - x0 >= 1.0 && y1 - y0 >= 1.0 {
                filters.push(format!("drawbox=x={:.0}:y={:.0}:w={:.0}:h={:.0}:color=black@{}:t=fill:{when}", x0, y0, x1 - x0, y1 - y0, TextItem::SHADE));
            }
        }
        for (j, l) in title.lines.iter().enumerate().filter(|(_, l)| !l.text.trim().is_empty()) {
            let font = match &l.font {
                TitleFont::File(p) => p.clone(),
                TitleFont::Own(name, bytes) => {
                    let p = dir.join(name);
                    if !files.iter().any(|(f, _)| *f == p) {
                        files.push((p.clone(), (*bytes).into()));
                    }
                    p
                }
            };
            let text = dir.join(format!("{i}-{j}.txt"));
            files.push((text.clone(), l.text.clone().into_bytes().into()));
            let base = top + line * j as f32 + BASELINE * size;
            let extra = match t.backing {
                TextBacking::Outline => format!(":borderw={:.0}:bordercolor=black", (TextItem::OUTLINE * size).max(1.0)),
                TextBacking::Shadow => {
                    let d = (TextItem::SHADOW * size).max(1.0);
                    format!(":shadowx={d:.0}:shadowy={d:.0}:shadowcolor=black@{}", TextItem::SHADE)
                }
                TextBacking::None | TextBacking::Box => String::new(),
            };
            filters.push(format!(
                "drawtext=fontfile={}:textfile={}:expansion=none:fontsize={size:.0}:fontcolor=0x{:06X}{extra}:x={:.2}:y={base:.2}-max_glyph_a:{when}",
                filter_quote(&font),
                filter_quote(&text),
                t.color & 0xFFFFFF,
                cx - l.width * size / 2.0,
            ));
        }
    }
    (filters, files)
}

/// Frame rate motion blur samples at, as a multiple of the output rate.
pub fn blur_factor(tl: &Timeline) -> u32 {
    let out = tl.output_fps() as f64;
    let src = tl.clips.iter().map(|c| if c.fps > 0.0 { c.fps * c.speed } else { out }).fold(0.0, f64::max);
    match tl.export.motion_blur.quality {
        // Interpolation makes the frames, so pick enough for a smooth blur.
        BlurQuality::Interpolated => 8,
        BlurQuality::Blend => ((src / out).round() as u32).clamp(1, 16),
    }
}

/// Frames averaged into each output frame.
pub fn blur_frames(tl: &Timeline) -> u32 {
    let k = blur_factor(tl);
    let shutter = (tl.export.motion_blur.shutter / 360.0).clamp(0.05, 1.0);
    // Blending one frame is no blur at all, so take at least two when there
    // are two to take.
    ((k as f32 * shutter).round() as u32).clamp(k.min(2), k.max(1))
}

pub(crate) fn ffmpeg_program() -> OsString {
    std::env::var_os("CINDER_FFMPEG").unwrap_or_else(|| "ffmpeg".into())
}

fn crf(codec: ExportCodec, q: ExportQuality) -> u32 {
    match (codec, q) {
        (ExportCodec::H264, ExportQuality::Draft) => 28,
        (ExportCodec::H264, ExportQuality::Good) => 21,
        (ExportCodec::H264, ExportQuality::High) => 17,
        (ExportCodec::Hevc, ExportQuality::Draft) => 30,
        (ExportCodec::Hevc, ExportQuality::Good) => 24,
        (ExportCodec::Hevc, ExportQuality::High) => 20,
        (ExportCodec::Av1, ExportQuality::Draft) => 42,
        (ExportCodec::Av1, ExportQuality::Good) => 32,
        (ExportCodec::Av1, ExportQuality::High) => 26,
    }
}

fn secs(v: f64) -> String {
    format!("{:.6}", v.max(0.0))
}

/// Filters for one lane after its clips are joined: volume, balance and
/// sync offset, ending `total` seconds long.
fn lane_chain(lane: &cinder_core::timeline::Lane, total: f64) -> String {
    let mut f = format!("volume={:.2}dB", lane.gain_db);
    if lane.pan.abs() > 0.005 {
        let (l, r) = lane.balance_gains();
        f.push_str(&format!(",pan=stereo|c0={l:.4}*c0|c1={r:.4}*c1"));
    }
    match lane.offset_ms {
        0 => {}
        ms if ms > 0 => f.push_str(&format!(",adelay={ms}:all=1,atrim=duration={}", secs(total))),
        ms => f.push_str(&format!(",atrim=start={},asetpts=PTS-STARTPTS,apad,atrim=duration={}", secs(-ms as f64 / 1000.0), secs(total))),
    }
    f
}

/// FFmpeg's name for a transition. The viewer's shader draws the same ones.
/// The filter that keeps only a lane's pieces, each at its level and with
/// its fades, for a source that was opened at `from` seconds.
fn shape_filter(envs: &[Env], from: f64) -> String {
    let one = |e: &Env| {
        let mut f = format!("{:.5}", e.gain);
        if e.from.is_finite() {
            let a = e.from - from;
            f.push_str(&format!("*gte(t,{a:.6})"));
            if e.fade_in > 0.0 {
                f.push_str(&format!("*min(1,(t-({a:.6}))/{:.6})", e.fade_in));
            }
        }
        if e.to.is_finite() {
            let b = e.to - from;
            f.push_str(&format!("*lt(t,{b:.6})"));
            if e.fade_out > 0.0 {
                f.push_str(&format!("*min(1,({b:.6}-t)/{:.6})", e.fade_out));
            }
        }
        f
    };
    // `aeval` works sample by sample, so cuts land where they were made.
    format!("aeval=exprs='val(ch)*({})':c=same,", envs.iter().map(one).collect::<Vec<_>>().join("+"))
}

fn xfade_name(k: TransitionKind) -> &'static str {
    match k {
        TransitionKind::Crossfade => "fade",
        TransitionKind::Black => "fadeblack",
        TransitionKind::Slide => "slideleft",
        TransitionKind::Wipe => "wipeleft",
        TransitionKind::Zoom => "zoomin",
    }
}

/// Join the clips of `run` with their transitions, picture or one lane's
/// sound, and return the label of the result. `lane` is `v` or `a_<lane>`.
fn join_run(g: &mut Vec<String>, run: &[usize], kind: &str, lane: &str, tl: &Timeline, spans: &[TransitionSpan], video: bool) -> String {
    let label = |i: usize| if video { format!("[v{i}]") } else { format!("[a{i}{}]", &lane[1..]) };
    let mut whole = label(run[0]);
    if run.len() == 1 {
        return whole;
    }
    let start = tl.start_of(run[0]);
    for &i in &run[1..] {
        let Some(s) = spans.iter().find(|s| s.index == i) else { continue };
        let out = format!("[{kind}j{i}{}]", if video { "" } else { &lane[1..] });
        let next = label(i);
        g.push(if video {
            format!("{whole}{next}xfade=transition={}:duration={}:offset={}{out}", xfade_name(s.kind), secs(s.len()), secs(s.start - start))
        } else {
            // Equal power, so two unlike sounds keep their loudness.
            format!("{whole}{next}acrossfade=d={}:c1=qsin:c2=qsin{out}", secs(s.len()))
        });
        whole = out;
    }
    // Exactly as long as its clips, so picture and sound stay together.
    let len: f64 = run.iter().map(|&i| tl.clips[i].duration()).sum();
    let out = format!("[{kind}r{}{}]", run[0], if video { "" } else { &lane[1..] });
    g.push(if video { format!("{whole}tpad=stop_mode=clone:stop_duration=0.5,trim=duration={},setpts=PTS-STARTPTS{out}", secs(len)) } else { format!("{whole}apad,atrim=duration={}{out}", secs(len)) });
    out
}

/// Quote a path for an FFmpeg concat list.
fn concat_quote(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))
}

/// Whether this export copies the footage instead of encoding it.
pub fn is_stream_copy(tl: &Timeline) -> bool {
    tl.export.preset == ExportPreset::Original && tl.can_stream_copy()
}

/// The file extension an export of `tl` gets.
pub fn extension(tl: &Timeline) -> &'static str {
    if tl.export.preset == ExportPreset::AudioOnly {
        return "m4a";
    }
    match tl.export.container {
        Container::Mkv => "mkv",
        Container::Mp4 => "mp4",
    }
}

/// Build the FFmpeg command for `tl`. Fails when there is nothing to render.
pub fn plan(tl: &Timeline, output: &Path) -> Result<RenderPlan, String> {
    plan_with(tl, output, None)
}

/// [`plan`], burning in the keystroke overlay when the export asks for it
/// and the clips have keys.
pub fn plan_with(tl: &Timeline, output: &Path, burn: Option<&Burn>) -> Result<RenderPlan, String> {
    if tl.clips.is_empty() {
        return Err("Add a video clip to the timeline first".into());
    }
    if is_stream_copy(tl) {
        return Ok(copy_plan(tl, output));
    }
    let total = tl.duration();
    let (w, h) = tl.output_size();
    let out_fps = tl.output_fps();
    let audio_only = tl.export.preset == ExportPreset::AudioOnly;
    let blur = tl.export.motion_blur.enabled && !audio_only;
    let factor = if blur { blur_factor(tl) } else { 1 };
    let work_fps = out_fps * factor;

    let mut args: Vec<OsString> = vec!["-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into(), "-y".into()];
    let mut g: Vec<String> = Vec::new();

    // Lanes heard in a downmix (see `mix_lanes`), and lanes kept as their
    // own tracks; a lane can be both.
    let mixed: Vec<usize> = match tl.audio_mode() {
        AudioMode::Mix | AudioMode::MixAndTracks => tl.mix_lanes(),
        AudioMode::Tracks => Vec::new(),
    };
    let separate: Vec<usize> = match tl.audio_mode() {
        // Master is rebuilt from the tracks (or left out), never copied as
        // it was recorded: it would not follow their edits.
        AudioMode::Tracks | AudioMode::MixAndTracks => tl.shown_lanes().into_iter().filter(|&i| !tl.lanes[i].muted).collect(),
        AudioMode::Mix => Vec::new(),
    };
    let live: Vec<usize> = (0..tl.lanes.len()).filter(|k| mixed.contains(k) || separate.contains(k)).collect();

    // Clips under a transition go on past their cuts, with footage that was
    // trimmed away; where the file has none, the edge picture is held and
    // the sound is silent.
    let spans = tl.transitions();
    let into = |i: usize| spans.iter().find(|s| s.index == i);
    for (i, c) in tl.clips.iter().enumerate() {
        let lead = into(i).map_or(0.0, |s| s.cut - s.start);
        let tail = into(i + 1).map_or(0.0, |s| s.end - s.cut);
        let from = (c.in_s - lead * c.speed).max(0.0);
        let to = (c.out_s + tail * c.speed).min(c.source_duration.max(c.out_s));
        let (hold_before, hold_after) = ((lead - (c.in_s - from) / c.speed).max(0.0), (tail - (to - c.out_s) / c.speed).max(0.0));
        args.extend(["-ss".into(), secs(from).into(), "-t".into(), secs(to - from).into(), "-i".into(), c.source.clone().into_os_string()]);
        let d = c.duration() + lead + tail;
        if !audio_only {
            let mut v = format!("[{i}:v:0]setpts=(PTS-STARTPTS)/{:.6},scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1", c.speed);
            if blur && tl.export.motion_blur.quality == BlurQuality::Interpolated {
                v.push_str(&format!(",minterpolate=fps={work_fps}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1"));
            } else {
                v.push_str(&format!(",fps={work_fps}"));
            }
            if lead + tail > 0.0 {
                // (A little more is held at the end, for files that stop a
                // frame short of their stated length.)
                v.push_str(&format!(",tpad=start_mode=clone:start_duration={}:stop_mode=clone:stop_duration={}", secs(hold_before), secs(hold_after + 0.5)));
            }
            v.push_str(&format!(",trim=duration={},format=yuv420p[v{i}]", secs(d)));
            g.push(v);
        }
        for &k in &live {
            let shape = c.envelope(k);
            if (k as u32) < c.audio_tracks && shape.as_ref().is_none_or(|e| !e.is_empty()) {
                let tempo: Vec<String> = atempo_chain(c.speed).iter().map(|t| format!("atempo={t:.6}")).collect();
                g.push(format!(
                    "[{i}:a:{k}]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS,{}{}{},apad,atrim=duration={}[a{i}_{k}]",
                    shape.map(|e| shape_filter(&e, from)).unwrap_or_default(),
                    tempo.join(","),
                    // (`apad` after `atempo` and `adelay` loses the delay unless the
                    // samples are counted afresh.)
                    if hold_before > 0.0005 { format!(",adelay={:.0}:all=1,asetpts=N/SR/TB", hold_before * 1000.0) } else { String::new() },
                    secs(d)
                ));
            } else {
                g.push(format!("anullsrc=r=48000:cl=stereo,atrim=duration={}[a{i}_{k}]", secs(d)));
            }
        }
    }

    let has_video = !audio_only;
    if has_video || !live.is_empty() {
        // Clips joined by transitions become one piece each run.
        let mut pieces: Vec<Vec<usize>> = Vec::new();
        for i in 0..tl.clips.len() {
            match pieces.last_mut() {
                Some(run) if into(i).is_some() => run.push(i),
                _ => pieces.push(vec![i]),
            }
        }
        let mut pads = String::new();
        for run in &pieces {
            if has_video {
                pads.push_str(&join_run(&mut g, run, "v", "v", tl, &spans, true));
            }
            for &k in &live {
                pads.push_str(&join_run(&mut g, run, "a", &format!("a_{k}"), tl, &spans, false));
            }
        }
        let mut outs = if has_video { String::from("[vcat]") } else { String::new() };
        for &k in &live {
            outs.push_str(&format!("[acat{k}]"));
        }
        g.push(format!("{pads}concat=n={}:v={}:a={}{outs}", pieces.len(), has_video as u8, live.len()));
    }

    // The keystroke overlay, as a subtitle script over the finished picture.
    let mut ass_file = None;
    if has_video
        && tl.export.keys
        && let Some(b) = burn
    {
        let tracks: Vec<Option<cinder_core::overlay::KeyTrack>> = tl.clips.iter().map(|c| cinder_core::overlay::KeyTrack::load(&c.source)).collect();
        let mut at = 0.0;
        let mut pieces = Vec::new();
        for (c, k) in tl.clips.iter().zip(&tracks) {
            if let Some(k) = k {
                pieces.push(cinder_core::overlay::Placement { keys: k, src_in: c.in_s as f32, src_out: c.out_s as f32, at: at as f32, speed: c.speed as f32 });
            }
            at += c.duration();
        }
        if !pieces.is_empty() {
            let script = cinder_core::overlay::to_ass(&b.overlay, &pieces, w, h, b.accent);
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            ass_file = Some((std::env::temp_dir().join(format!("cinder-keys-{}-{stamp}.ass", std::process::id())), script));
        }
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let text_dir = std::env::temp_dir().join(format!("cinder-text-{}-{stamp}", std::process::id()));
    let (mut over, text_files) = match burn {
        Some(b) if has_video => title_filters(tl, &b.titles, w, h, &text_dir),
        _ => Default::default(),
    };
    if let Some((path, _)) = &ass_file {
        // Under the texts, as in the viewer.
        over.insert(0, format!("ass=filename={}", filter_quote(path)));
    }
    let vout = if over.is_empty() { "[vout]" } else { "[vfin]" };
    if has_video {
        if blur {
            let n = blur_frames(tl);
            if n > 1 {
                g.push(format!("[vcat]tmix=frames={n},fps={out_fps}{vout}"));
            } else {
                g.push(format!("[vcat]fps={out_fps}{vout}"));
            }
        } else {
            g.push(format!("[vcat]null{vout}"));
        }
        if !over.is_empty() {
            g.push(format!("[vfin]{}[vout]", over.join(",")));
        }
    }

    // Lane volume, balance and offset; split when one feeds both the mix
    // and its own track.
    let mut mix_ins: Vec<String> = Vec::new();
    let mut own: Vec<(String, String)> = Vec::new();
    for &k in &live {
        let lane = &tl.lanes[k];
        let chain = lane_chain(lane, total);
        let (in_mix, alone) = (mixed.contains(&k), separate.contains(&k));
        if in_mix && alone {
            g.push(format!("[acat{k}]{chain},asplit=2[lm{k}][ls{k}]"));
            mix_ins.push(format!("[lm{k}]"));
            own.push((format!("[ls{k}]"), lane.title().to_string()));
        } else {
            g.push(format!("[acat{k}]{chain}[l{k}]"));
            if in_mix {
                mix_ins.push(format!("[l{k}]"));
            } else {
                own.push((format!("[l{k}]"), lane.title().to_string()));
            }
        }
    }

    // Music.
    let mut music_label = None;
    let music: Vec<_> = if tl.music_lane.muted { Vec::new() } else { tl.music.iter().filter(|m| m.at < total).collect() };
    if !music.is_empty() {
        let base = tl.clips.len();
        for (j, m) in music.iter().enumerate() {
            args.extend(["-ss".into(), secs(m.in_s).into(), "-t".into(), secs(m.duration()).into(), "-i".into(), m.source.clone().into_os_string()]);
            let delay = (m.at * 1000.0).round() as u64;
            g.push(format!(
                "[{}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS,adelay={delay}:all=1,volume={:.2}dB[m{j}]",
                base + j,
                m.gain_db + tl.music_lane.gain_db
            ));
        }
        let ins: String = (0..music.len()).map(|j| format!("[m{j}]")).collect();
        g.push(format!("{ins}amix=inputs={}:normalize=0:duration=longest,apad,atrim=duration={}[mus]", music.len(), secs(total)));
        music_label = Some("[mus]".to_string());
    }

    // Final audio tracks: (label, title).
    let mut tracks: Vec<(String, String)> = Vec::new();
    match tl.audio_mode() {
        AudioMode::Mix | AudioMode::MixAndTracks => {
            // With the tracks beside it, it is their Master, as in Cinder's
            // own recordings: opened again, nothing is heard twice. Music
            // is then a track too, or it would only be in the Master.
            let title = if own.is_empty() { "Mix" } else { cinder_core::timeline::MASTER };
            if !own.is_empty()
                && let Some(m) = &mut music_label
            {
                g.push(format!("{m}asplit=2[mm][ms]"));
                *m = "[mm]".into();
                own.push(("[ms]".into(), "Music".into()));
            }
            let mut ins = mix_ins;
            ins.extend(music_label.clone());
            match ins.len() {
                0 => {}
                1 => tracks.push((ins[0].clone(), title.into())),
                n => {
                    g.push(format!("{}amix=inputs={n}:normalize=0:duration=longest,atrim=duration={}[mix]", ins.concat(), secs(total)));
                    tracks.push(("[mix]".into(), title.into()));
                }
            }
            tracks.extend(own);
        }
        AudioMode::Tracks => {
            let mut lanes = own.into_iter();
            match (lanes.next(), music_label) {
                (Some((l, name)), Some(m)) => {
                    g.push(format!("{l}{m}amix=inputs=2:normalize=0:duration=first[first]"));
                    tracks.push(("[first]".into(), name));
                }
                (Some(first), None) => tracks.push(first),
                (None, Some(m)) => tracks.push((m, "Music".into())),
                (None, None) => {}
            }
            tracks.extend(lanes);
        }
    }
    if audio_only && tracks.is_empty() {
        return Err("Every audio lane is muted, so there is no sound to export".into());
    }

    let graph = g.join(";");
    args.extend(["-filter_complex".into(), graph.clone().into()]);
    if has_video {
        args.extend(["-map".into(), "[vout]".into()]);
    }
    for (label, _) in &tracks {
        args.extend(["-map".into(), label.clone().into()]);
    }

    if has_video {
        let q = crf(tl.export.codec, tl.export.quality).to_string();
        match tl.export.codec {
            ExportCodec::H264 => args.extend(["-c:v", "libx264", "-preset", "medium", "-crf", &q, "-profile:v", "high"].map(OsString::from)),
            ExportCodec::Hevc => {
                args.extend(["-c:v", "libx265", "-preset", "medium", "-crf", &q, "-x265-params", "log-level=error"].map(OsString::from));
                if tl.export.container == Container::Mp4 {
                    args.extend(["-tag:v", "hvc1"].map(OsString::from));
                }
            }
            ExportCodec::Av1 => args.extend(["-c:v", "libsvtav1", "-preset", "8", "-crf", &q].map(OsString::from)),
        }
        args.extend(["-pix_fmt", "yuv420p", "-r"].map(OsString::from));
        args.push(out_fps.to_string().into());
    } else {
        args.push("-vn".into());
    }
    if !tracks.is_empty() {
        let rate = if tl.export.preset == ExportPreset::Small { "128k" } else { "192k" };
        args.extend(["-c:a", "aac", "-b:a", rate].map(OsString::from));
        for (n, (_, title)) in tracks.iter().enumerate() {
            args.push(format!("-metadata:s:a:{n}").into());
            args.push(format!("title={title}").into());
        }
    }
    if audio_only || tl.export.container == Container::Mp4 {
        args.extend(["-movflags", "+faststart"].map(OsString::from));
    }
    args.extend(["-progress", "pipe:1", "-nostats"].map(OsString::from));
    args.push(output.as_os_str().to_owned());

    Ok(RenderPlan { args, duration: total, output: output.to_path_buf(), graph, concat_list: None, ass_file, text_files })
}

/// Join the clips' kept ranges without encoding (FFmpeg's concat demuxer
/// with in and out points), keeping each unmuted lane as its own track.
fn copy_plan(tl: &Timeline, output: &Path) -> RenderPlan {
    let mut list = String::from("ffconcat version 1.0\n");
    for c in &tl.clips {
        list.push_str(&format!("file {}\ninpoint {}\noutpoint {}\n", concat_quote(&c.source), secs(c.in_s), secs(c.out_s)));
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let list_path = std::env::temp_dir().join(format!("cinder-concat-{}-{stamp}.txt", std::process::id()));
    let mut args: Vec<OsString> = vec!["-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into(), "-y".into()];
    args.extend(["-f", "concat", "-safe", "0", "-i"].map(OsString::from));
    args.push(list_path.clone().into_os_string());
    args.extend(["-map", "0:v:0"].map(OsString::from));
    // Master is kept as recorded only while it is still the exact mix: with
    // any track muted it would bring that track's sound along.
    let muted = tl.shown_lanes().into_iter().any(|i| tl.lanes[i].muted);
    let lanes: Vec<usize> =
        tl.lanes.iter().enumerate().filter(|(i, l)| !l.muted && !l.silent && !(muted && cinder_core::timeline::is_master(&tl.lanes, *i))).map(|(i, _)| i).collect();
    for k in &lanes {
        args.extend(["-map".into(), format!("0:a:{k}?").into()]);
    }
    args.extend(["-c", "copy", "-avoid_negative_ts", "make_zero"].map(OsString::from));
    for (n, k) in lanes.iter().enumerate() {
        args.push(format!("-metadata:s:a:{n}").into());
        args.push(format!("title={}", tl.lanes[*k].title()).into());
    }
    if tl.export.container == Container::Mp4 {
        args.extend(["-movflags", "+faststart"].map(OsString::from));
    }
    args.extend(["-progress", "pipe:1", "-nostats"].map(OsString::from));
    args.push(output.as_os_str().to_owned());
    RenderPlan { args, duration: tl.duration(), output: output.to_path_buf(), graph: "copy".into(), concat_list: Some((list_path, list)), ass_file: None, text_files: Vec::new() }
}

/// Run a plan. `progress` gets 0.0 to 1.0. Setting `cancel` stops the render
/// and removes the partial file.
pub fn run(plan: &RenderPlan, progress: impl FnMut(f32), cancel: &AtomicBool) -> Result<(), String> {
    if let Some(dir) = plan.output.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Under another name until it is whole: a half-made export never shows
    // up in the Library, whatever happens meanwhile.
    super::share::aside(&plan.output, |part| run_to(plan, part, progress, cancel).map(|()| 0)).map(|_| ())
}

/// The reason in FFmpeg's log: its last line that says something.
fn reason(log: &str) -> &str {
    let said = |l: &&str| !l.trim().is_empty() && !l.trim().starts_with("Conversion failed");
    let line = log.lines().find(|l| l.contains("No space left")).or_else(|| log.lines().rfind(said)).unwrap_or("ffmpeg stopped");
    // Without "[out#0/mp4 @ 0x55d0c8a3]" in front.
    line.rsplit_once("] ").filter(|_| line.starts_with('[')).map_or(line, |(_, l)| l).trim()
}

/// Make the file at `output`, whose name needn't say its kind.
fn run_to(plan: &RenderPlan, output: &Path, mut progress: impl FnMut(f32), cancel: &AtomicBool) -> Result<(), String> {
    let format = match plan.output.extension().and_then(|e| e.to_str()) {
        Some("mkv") => "matroska",
        Some("m4a") => "ipod",
        Some("mov") => "mov",
        _ => "mp4",
    };
    // (The plan's last argument is the finished file.)
    let args = plan.args.split_last().map_or(&[][..], |(_, rest)| rest);
    for (path, text) in plan.concat_list.iter().chain(&plan.ass_file) {
        std::fs::write(path, text).map_err(|e| e.to_string())?;
    }
    let text_dir = plan.text_files.first().and_then(|(p, _)| p.parent());
    struct Cleanup<'a>(Vec<&'a Path>, Option<&'a Path>);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            for p in &self.0 {
                let _ = std::fs::remove_file(p);
            }
            if let Some(d) = self.1 {
                let _ = std::fs::remove_dir_all(d);
            }
        }
    }
    let _cleanup = Cleanup(plan.concat_list.iter().chain(&plan.ass_file).map(|(p, _)| p.as_path()).collect(), text_dir);
    if let Some(d) = text_dir {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    for (path, bytes) in &plan.text_files {
        std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    }
    let mut child = Command::new(ffmpeg_program())
        .args(args)
        .args(["-f", format])
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start ffmpeg: {e}. Install the ffmpeg package."))?;

    let mut stderr = child.stderr.take().expect("piped");
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    let stdout = child.stdout.take().expect("piped");
    let mut cancelled = false;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            let _ = child.kill();
            break;
        }
        // `out_time_us` (and the misnamed `out_time_ms`) are microseconds.
        if let Some(v) = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms=")) {
            if let Ok(us) = v.trim().parse::<i64>()
                && plan.duration > 0.0 {
                    progress(((us as f64 / 1e6) / plan.duration).clamp(0.0, 1.0) as f32);
                }
        } else if line == "progress=end" {
            progress(1.0);
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let log = errors.join().unwrap_or_default();
    if cancelled || cancel.load(Ordering::Relaxed) {
        return Err("Export cancelled".into());
    }
    if !status.success() {
        return Err(reason(&log).to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_core::timeline::MotionBlur;

    fn tl() -> Timeline {
        let mut t = Timeline::default();
        let id4 = t.add_clip("/v/a.mkv".into(), 10.0, 1920, 1080, 240.0, 4);
        t.set_audio_names(id4, ["Master", "Game", "Mic", "External"].map(String::from).to_vec());
        t.add_clip("/v/b.mp4".into(), 6.0, 1280, 720, 60.0, 1);
        t.export.fps = Some(60);
        t.export.sound = Some(AudioMode::Tracks);
        t
    }

    #[test]
    fn the_log_gives_a_reason() {
        assert_eq!(reason("[libx264 @ 0x5] warning\n[out#0/mp4 @ 0x55] Error opening output: Permission denied\nConversion failed!\n"), "Error opening output: Permission denied");
        assert_eq!(reason("[a] No space left on device\n[b] Error closing file\n"), "No space left on device");
        assert_eq!(reason("\n"), "ffmpeg stopped");
    }

    #[test]
    fn graph_has_every_clip_and_lane() {
        let t = tl();
        let p = plan(&t, Path::new("/tmp/out.mp4")).unwrap();
        assert_eq!(p.duration, 16.0);
        // Lane 0 is Master, a copy of the rest: separate tracks are lanes 1 to 3.
        assert!(p.graph.contains("concat=n=2:v=1:a=3[vcat][acat1][acat2][acat3]"), "{}", p.graph);
        // The second clip has one audio stream, so lanes 1 to 3 are silence.
        assert!(p.graph.contains("anullsrc=r=48000:cl=stereo,atrim=duration=6.000000[a1_3]"));
        assert_eq!(p.args.iter().filter(|a| *a == "-map").count(), 4);
        assert!(p.graph.contains("[vcat]null[vout]"));
    }

    #[test]
    fn muted_lanes_and_mixdown() {
        let mut t = tl();
        t.lanes[1].muted = true;
        t.lanes[2].muted = true;
        t.lanes[3].muted = true;
        t.add_music("/m/song.flac".into(), 30.0, 2.5);
        t.export.sound = Some(AudioMode::Mix);
        let p = plan(&t, Path::new("/tmp/out.mkv")).unwrap();
        // Every track muted: Master does not stand in, only the music is heard.
        assert!(!p.graph.contains("[acat0]"), "{}", p.graph);
        assert!(p.graph.contains("adelay=2500:all=1"), "{}", p.graph);
        assert_eq!(p.args.iter().filter(|a| *a == "-map").count(), 2);
    }

    #[test]
    fn speed_and_motion_blur() {
        let mut t = tl();
        let id = t.clips[0].id;
        t.set_speed(id, 0.25);
        t.export.motion_blur = MotionBlur { enabled: true, shutter: 180.0, quality: BlurQuality::Blend };
        // 240 fps slowed to a quarter is 60 fps of real frames: no extra frames to blend.
        assert_eq!(blur_factor(&t), 1);
        t.set_speed(id, 1.0);
        assert_eq!(blur_factor(&t), 4);
        assert_eq!(blur_frames(&t), 2);
        t.export.motion_blur.shutter = 45.0;
        assert_eq!(blur_frames(&t), 2, "never a single frame when two exist");
        t.export.motion_blur.shutter = 360.0;
        assert_eq!(blur_frames(&t), 4);
        t.export.motion_blur.shutter = 180.0;
        let p = plan(&t, Path::new("/tmp/out.mp4")).unwrap();
        assert!(p.graph.contains("fps=240"), "{}", p.graph);
        assert!(p.graph.contains("[vcat]tmix=frames=2,fps=60[vout]"));
        t.set_speed(id, 4.0);
        let p = plan(&t, Path::new("/tmp/out.mp4")).unwrap();
        assert!(p.graph.contains("atempo=2.000000,atempo=2.000000"));
    }

    #[test]
    fn mix_and_tracks_balance_and_offset() {
        let mut t = tl();
        t.export.sound = Some(AudioMode::MixAndTracks);
        t.lanes[2].pan = -0.5;
        t.lanes[2].offset_ms = 120;
        t.lanes[3].offset_ms = -80;
        let p = plan(&t, Path::new("/tmp/out.mp4")).unwrap();
        // Game, Mic and External are mixed (not Master) and kept alone too.
        assert!(p.graph.contains("asplit=2[lm1][ls1]"), "{}", p.graph);
        assert!(p.graph.contains("pan=stereo|c0=1.0000*c0|c1=0.5000*c1,adelay=120:all=1"), "{}", p.graph);
        assert!(p.graph.contains("atrim=start=0.080000"), "{}", p.graph);
        assert!(p.graph.contains("[lm1][lm2][lm3]amix=inputs=3"), "{}", p.graph);
        // Video, the mix, then the three separate lanes (not Master).
        assert_eq!(p.args.iter().filter(|a| *a == "-map").count(), 5);
        // Opened again, the first is known to be the others mixed, and the
        // music is a track, so none of it is lost or heard twice.
        t.add_music("/tmp/song.mp3".into(), 3.0, 0.0);
        let p = plan(&t, Path::new("/tmp/out.mp4")).unwrap();
        let titles: Vec<String> = p.args.iter().filter_map(|a| a.to_str()?.strip_prefix("title=").map(String::from)).collect();
        assert_eq!(titles, ["Master", "Game", "Mic", "External", "Music"], "{}", p.graph);
    }

    #[test]
    fn audio_only_and_stream_copy() {
        let mut t = tl();
        ExportPreset::AudioOnly.apply(&mut t.export);
        t.export.sound = Some(AudioMode::Mix);
        let p = plan(&t, Path::new("/tmp/out.m4a")).unwrap();
        assert!(!p.graph.contains("[vout]"));
        assert!(p.args.iter().any(|a| a == "-vn"));
        assert_eq!(extension(&t), "m4a");

        let mut t = Timeline::default();
        let id4 = t.add_clip("/v/a.mkv".into(), 10.0, 1920, 1080, 60.0, 4);
        t.set_audio_names(id4, ["Master", "Game", "Mic", "External"].map(String::from).to_vec());
        let id4 = t.add_clip("/v/b.mkv".into(), 8.0, 1920, 1080, 60.0, 4);
        t.set_audio_names(id4, ["Master", "Game", "Mic", "External"].map(String::from).to_vec());
        ExportPreset::Original.apply(&mut t.export);
        t.export.sound = Some(AudioMode::Tracks);
        let maps = |p: &RenderPlan| p.args.windows(2).filter(|a| a[0] == "-map").map(|a| a[1].to_string_lossy().into_owned()).collect::<Vec<_>>();
        let p = plan(&t, Path::new("/tmp/out.mkv")).unwrap();
        assert_eq!(maps(&p), ["0:v:0", "0:a:0?", "0:a:1?", "0:a:2?", "0:a:3?"], "untouched, everything is copied");
        t.lanes[2].muted = true;
        let p = plan(&t, Path::new("/tmp/out.mkv")).unwrap();
        assert_eq!(p.graph, "copy");
        assert_eq!(maps(&p), ["0:v:0", "0:a:1?", "0:a:3?"], "Master still has the muted Mic in it");
        let list = &p.concat_list.as_ref().unwrap().1;
        assert!(list.contains("file '/v/b.mkv'\ninpoint 0.000000\noutpoint 8.000000"), "{list}");
        // A speed change needs an encode.
        let id = t.clips[0].id;
        t.set_speed(id, 2.0);
        assert_ne!(plan(&t, Path::new("/tmp/out.mkv")).unwrap().graph, "copy");
    }

    #[test]
    fn empty_timeline_is_an_error() {
        assert!(plan(&Timeline::default(), Path::new("/tmp/x.mp4")).is_err());
    }

    #[test]
    fn texts_are_drawn_after_blur_and_never_quoted_in_the_graph() {
        let mut t = tl();
        let id = t.add_text("50% off: it's 'here'", 2.0);
        t.add_text("Past the end", 0.0);
        t.texts[1].at = 99.0;
        t.text_mut(id).unwrap().backing = cinder_core::timeline::TextBacking::Box;
        let line = |s: &str| Title { lines: vec![TitleLine { text: s.into(), width: 4.0, font: TitleFont::Own("bold.ttf", b"font") }] };
        let burn = Burn { overlay: Default::default(), accent: 0, titles: vec![line("50% off: it's 'here'"), line("Past the end")] };
        t.export.motion_blur.enabled = true;
        let p = plan_with(&t, Path::new("/tmp/out.mp4"), Some(&burn)).unwrap();
        assert!(p.graph.contains("[vfin];[vfin]drawbox=") && !p.graph.contains("50%"), "{}", p.graph);
        assert_eq!(p.graph.matches("drawtext=").count(), 1);
        assert!(p.graph.contains("enable='gte(t,2.0000)*lt(t,5.0000)'"), "{}", p.graph);
        assert_eq!(p.text_files.len(), 2, "the font and the one line");
        assert_eq!(filter_quote(Path::new("/a:b/it's")), r"'/a\:b/it'\\\''s'");
    }
}

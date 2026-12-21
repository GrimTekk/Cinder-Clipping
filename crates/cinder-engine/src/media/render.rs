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
use cinder_core::timeline::{atempo_chain, AudioMode, BlurQuality, ExportCodec, ExportPreset, ExportQuality, Timeline};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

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
}

/// Burning the keystroke overlay into an export.
pub struct Burn {
    pub overlay: cinder_core::overlay::Overlay,
    /// The accent colour for keys that are down, 0xRRGGBB.
    pub accent: u32,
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
    let mixed: Vec<usize> = match tl.export.audio {
        AudioMode::Mix | AudioMode::MixAndTracks => tl.mix_lanes(),
        AudioMode::Tracks => Vec::new(),
    };
    let separate: Vec<usize> = match tl.export.audio {
        // Master is rebuilt from the tracks (or left out), never copied as
        // it was recorded: it would not follow their edits.
        AudioMode::Tracks | AudioMode::MixAndTracks => tl.shown_lanes().into_iter().filter(|&i| !tl.lanes[i].muted).collect(),
        AudioMode::Mix => Vec::new(),
    };
    let live: Vec<usize> = (0..tl.lanes.len()).filter(|k| mixed.contains(k) || separate.contains(k)).collect();

    for (i, c) in tl.clips.iter().enumerate() {
        args.extend(["-ss".into(), secs(c.in_s).into(), "-t".into(), secs(c.out_s - c.in_s).into(), "-i".into(), c.source.clone().into_os_string()]);
        let d = c.duration();
        if !audio_only {
            let mut v = format!("[{i}:v:0]setpts=(PTS-STARTPTS)/{:.6},scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1", c.speed);
            if blur && tl.export.motion_blur.quality == BlurQuality::Interpolated {
                v.push_str(&format!(",minterpolate=fps={work_fps}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1"));
            } else {
                v.push_str(&format!(",fps={work_fps}"));
            }
            v.push_str(&format!(",trim=duration={},format=yuv420p[v{i}]", secs(d)));
            g.push(v);
        }
        for &k in &live {
            if (k as u32) < c.audio_tracks {
                let tempo: Vec<String> = atempo_chain(c.speed).iter().map(|t| format!("atempo={t:.6}")).collect();
                g.push(format!(
                    "[{i}:a:{k}]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS,{},apad,atrim=duration={}[a{i}_{k}]",
                    tempo.join(","),
                    secs(d)
                ));
            } else {
                g.push(format!("anullsrc=r=48000:cl=stereo,atrim=duration={}[a{i}_{k}]", secs(d)));
            }
        }
    }

    let has_video = !audio_only;
    if has_video || !live.is_empty() {
        let mut pads = String::new();
        for i in 0..tl.clips.len() {
            if has_video {
                pads.push_str(&format!("[v{i}]"));
            }
            for &k in &live {
                pads.push_str(&format!("[a{i}_{k}]"));
            }
        }
        let mut outs = if has_video { String::from("[vcat]") } else { String::new() };
        for &k in &live {
            outs.push_str(&format!("[acat{k}]"));
        }
        g.push(format!("{pads}concat=n={}:v={}:a={}{outs}", tl.clips.len(), has_video as u8, live.len()));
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
    let vout = if ass_file.is_some() { "[vfin]" } else { "[vout]" };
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
        if let Some((path, _)) = &ass_file {
            g.push(format!("[vfin]ass=filename='{}'[vout]", path.display().to_string().replace('\\', "/").replace('\'', "")));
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
    match tl.export.audio {
        AudioMode::Mix | AudioMode::MixAndTracks => {
            let mut ins = mix_ins;
            ins.extend(music_label.clone());
            match ins.len() {
                0 => {}
                1 => tracks.push((ins[0].clone(), "Mix".into())),
                n => {
                    g.push(format!("{}amix=inputs={n}:normalize=0:duration=longest,atrim=duration={}[mix]", ins.concat(), secs(total)));
                    tracks.push(("[mix]".into(), "Mix".into()));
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

    Ok(RenderPlan { args, duration: total, output: output.to_path_buf(), graph, concat_list: None, ass_file })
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
    // An untouched copy keeps Master as recorded (it is still the exact
    // mix), minus muted and silent tracks.
    let lanes: Vec<usize> = tl.lanes.iter().enumerate().filter(|(_, l)| !l.muted && !l.silent).map(|(i, _)| i).collect();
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
    RenderPlan { args, duration: tl.duration(), output: output.to_path_buf(), graph: "copy".into(), concat_list: Some((list_path, list)), ass_file: None }
}

/// Run a plan. `progress` gets 0.0 to 1.0. Setting `cancel` stops the render
/// and removes the partial file.
pub fn run(plan: &RenderPlan, mut progress: impl FnMut(f32), cancel: &AtomicBool) -> Result<(), String> {
    if let Some(dir) = plan.output.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    for (path, text) in plan.concat_list.iter().chain(&plan.ass_file) {
        std::fs::write(path, text).map_err(|e| e.to_string())?;
    }
    struct Cleanup<'a>(Vec<&'a Path>);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            for p in &self.0 {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    let _cleanup = Cleanup(plan.concat_list.iter().chain(&plan.ass_file).map(|(p, _)| p.as_path()).collect());
    let mut child = Command::new(ffmpeg_program())
        .args(&plan.args)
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
        let _ = std::fs::remove_file(&plan.output);
        return Err("Export cancelled".into());
    }
    if !status.success() {
        let _ = std::fs::remove_file(&plan.output);
        let last = log.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("ffmpeg stopped");
        return Err(last.to_string());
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
        t.export.audio = AudioMode::Tracks;
        t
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
        t.export.audio = AudioMode::Mix;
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
        t.export.audio = AudioMode::MixAndTracks;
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
    }

    #[test]
    fn audio_only_and_stream_copy() {
        let mut t = tl();
        ExportPreset::AudioOnly.apply(&mut t.export);
        t.export.audio = AudioMode::Mix;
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
        t.export.audio = AudioMode::Tracks;
        t.lanes[2].muted = true;
        let p = plan(&t, Path::new("/tmp/out.mkv")).unwrap();
        assert_eq!(p.graph, "copy");
        let list = &p.concat_list.as_ref().unwrap().1;
        assert!(list.contains("file '/v/b.mkv'\ninpoint 0.000000\noutpoint 8.000000"), "{list}");
        assert_eq!(p.args.iter().filter(|a| *a == "-map").count(), 4);
        // A speed change needs an encode.
        let id = t.clips[0].id;
        t.set_speed(id, 2.0);
        assert_ne!(plan(&t, Path::new("/tmp/out.mkv")).unwrap().graph, "copy");
    }

    #[test]
    fn empty_timeline_is_an_error() {
        assert!(plan(&Timeline::default(), Path::new("/tmp/x.mp4")).is_err());
    }
}

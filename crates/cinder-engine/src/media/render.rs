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
use cinder_core::timeline::{atempo_chain, AudioMode, BlurQuality, ExportCodec, ExportQuality, Timeline};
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
    /// The filter graph on its own, for logs and tests.
    pub graph: String,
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

fn ffmpeg_program() -> OsString {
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

/// Build the FFmpeg command for `tl`. Fails when there is nothing to render.
pub fn plan(tl: &Timeline, output: &Path) -> Result<RenderPlan, String> {
    if tl.clips.is_empty() {
        return Err("Add a video clip to the timeline first".into());
    }
    let total = tl.duration();
    let (w, h) = tl.output_size();
    let out_fps = tl.output_fps();
    let blur = tl.export.motion_blur.enabled;
    let factor = if blur { blur_factor(tl) } else { 1 };
    let work_fps = out_fps * factor;

    let mut args: Vec<OsString> = vec!["-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into(), "-y".into()];
    let mut g: Vec<String> = Vec::new();

    // Lanes that make it into the file: every unmuted one as its own track,
    // or, for one mix, only those that don't double up (see `mix_lanes`).
    let live: Vec<usize> = match tl.export.audio {
        AudioMode::Mix => tl.mix_lanes(),
        AudioMode::Tracks => tl.lanes.iter().enumerate().filter(|(_, l)| !l.muted).map(|(i, _)| i).collect(),
    };

    for (i, c) in tl.clips.iter().enumerate() {
        args.extend(["-ss".into(), secs(c.in_s).into(), "-t".into(), secs(c.out_s - c.in_s).into(), "-i".into(), c.source.clone().into_os_string()]);
        let d = c.duration();
        let mut v = format!("[{i}:v:0]setpts=(PTS-STARTPTS)/{:.6},scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1", c.speed);
        if blur && tl.export.motion_blur.quality == BlurQuality::Interpolated {
            v.push_str(&format!(",minterpolate=fps={work_fps}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1"));
        } else {
            v.push_str(&format!(",fps={work_fps}"));
        }
        v.push_str(&format!(",trim=duration={},format=yuv420p[v{i}]", secs(d)));
        g.push(v);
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

    let mut pads = String::new();
    for i in 0..tl.clips.len() {
        pads.push_str(&format!("[v{i}]"));
        for &k in &live {
            pads.push_str(&format!("[a{i}_{k}]"));
        }
    }
    let mut outs = String::from("[vcat]");
    for &k in &live {
        outs.push_str(&format!("[acat{k}]"));
    }
    g.push(format!("{pads}concat=n={}:v=1:a={}{outs}", tl.clips.len(), live.len()));

    if blur {
        let n = blur_frames(tl);
        if n > 1 {
            g.push(format!("[vcat]tmix=frames={n},fps={out_fps}[vout]"));
        } else {
            g.push(format!("[vcat]fps={out_fps}[vout]"));
        }
    } else {
        g.push("[vcat]null[vout]".into());
    }

    // Lane gains.
    let mut lane_labels: Vec<(String, String)> = Vec::new();
    for &k in &live {
        let lane = &tl.lanes[k];
        g.push(format!("[acat{k}]volume={:.2}dB[l{k}]", lane.gain_db));
        lane_labels.push((format!("[l{k}]"), lane.name.clone()));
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
        AudioMode::Mix => {
            let mut ins: Vec<String> = lane_labels.iter().map(|(l, _)| l.clone()).collect();
            ins.extend(music_label.clone());
            match ins.len() {
                0 => {}
                1 => tracks.push((ins[0].clone(), "Mix".into())),
                n => {
                    g.push(format!("{}amix=inputs={n}:normalize=0:duration=longest,atrim=duration={}[mix]", ins.concat(), secs(total)));
                    tracks.push(("[mix]".into(), "Mix".into()));
                }
            }
        }
        AudioMode::Tracks => {
            let mut lanes = lane_labels.into_iter();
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

    let graph = g.join(";");
    args.extend(["-filter_complex".into(), graph.clone().into(), "-map".into(), "[vout]".into()]);
    for (label, _) in &tracks {
        args.extend(["-map".into(), label.clone().into()]);
    }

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
    if !tracks.is_empty() {
        args.extend(["-c:a", "aac", "-b:a", "192k"].map(OsString::from));
        for (n, (_, title)) in tracks.iter().enumerate() {
            args.push(format!("-metadata:s:a:{n}").into());
            args.push(format!("title={title}").into());
        }
    }
    if tl.export.container == Container::Mp4 {
        args.extend(["-movflags", "+faststart"].map(OsString::from));
    }
    args.extend(["-progress", "pipe:1", "-nostats"].map(OsString::from));
    args.push(output.as_os_str().to_owned());

    Ok(RenderPlan { args, duration: total, output: output.to_path_buf(), graph })
}

/// Run a plan. `progress` gets 0.0 to 1.0. Setting `cancel` stops the render
/// and removes the partial file.
pub fn run(plan: &RenderPlan, mut progress: impl FnMut(f32), cancel: &AtomicBool) -> Result<(), String> {
    if let Some(dir) = plan.output.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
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
        t.add_clip("/v/a.mkv".into(), 10.0, 1920, 1080, 240.0, 4);
        t.add_clip("/v/b.mp4".into(), 6.0, 1280, 720, 60.0, 1);
        t.export.fps = Some(60);
        t
    }

    #[test]
    fn graph_has_every_clip_and_lane() {
        let t = tl();
        let p = plan(&t, Path::new("/tmp/out.mp4")).unwrap();
        assert_eq!(p.duration, 16.0);
        assert!(p.graph.contains("concat=n=2:v=1:a=4[vcat][acat0][acat1][acat2][acat3]"), "{}", p.graph);
        // The second clip has one audio stream, so lanes 1 to 3 are silence.
        assert!(p.graph.contains("anullsrc=r=48000:cl=stereo,atrim=duration=6.000000[a1_3]"));
        assert_eq!(p.args.iter().filter(|a| *a == "-map").count(), 5);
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
        assert!(p.graph.contains("concat=n=2:v=1:a=1[vcat][acat0]"));
        assert!(p.graph.contains("adelay=2500:all=1"));
        assert!(p.graph.contains("[l0][mus]amix=inputs=2"));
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
    fn empty_timeline_is_an_error() {
        assert!(plan(&Timeline::default(), Path::new("/tmp/x.mp4")).is_err());
    }
}

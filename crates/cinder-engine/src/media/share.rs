//! Copies that fit a size limit, for chat apps (Discord's free 20 MB,
//! Nitro's 50 or 500 MB): one H.264 + AAC MP4, every track mixed into one
//! (chat apps play only the first), picture size and frame rate chosen so
//! the bits left per pixel still look clean, encoded in two passes so the
//! file lands just under the limit.

use super::thumbs::MediaInfo;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// How a copy will look: what to tell the user before they make it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub height: u32,
    pub fps: u32,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub quality: Quality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Great,
    Good,
    Low,
    /// Too long for the limit to look like anything: trim it first.
    Poor,
}

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Quality::Great => "Great",
            Quality::Good => "Good",
            Quality::Low => "Low",
            Quality::Poor => "Poor",
        }
    }
}

/// Room kept for the MP4's own bookkeeping.
const OVERHEAD: f64 = 0.96;
/// Bits per pixel per frame H.264 needs for clean game footage, and the
/// least that is still watchable. At 60 fps a frame has less new in it.
fn clean_bpp(fps: u32) -> f64 {
    if fps > 30 { 0.055 } else { 0.075 }
}
fn low_bpp(fps: u32) -> f64 {
    if fps > 30 { 0.032 } else { 0.04 }
}

/// The size and frame rate a `duration`-second copy of a `src_h` p,
/// `src_fps` fps clip gets under `max_bytes`.
pub fn plan(duration: f64, src_h: u32, src_fps: f64, max_bytes: u64) -> Fit {
    let duration = duration.max(0.5);
    let total_kbps = (max_bytes as f64 * 8.0 * OVERHEAD / duration / 1000.0).max(64.0);
    let audio_kbps = if total_kbps < 900.0 { 64 } else { 128 };
    let video_kbps = (total_kbps - audio_kbps as f64).max(48.0);
    let src_fps = if src_fps > 1.0 { src_fps } else { 60.0 };
    // Games are watched for their motion: a smaller picture at 60 fps before
    // a larger one at 30.
    let options = |fps: u32| [1080, 900, 720, 540, 480, 360].into_iter().filter(move |&h| h <= src_h.max(360) && fps as f64 <= src_fps + 1.0 && (fps == 30 || h >= 480)).map(move |h| (h, fps));
    let bpp = |h: u32, f: u32| video_kbps * 1000.0 / ((h as f64 * 16.0 / 9.0) * h as f64 * f as f64);
    let largest = options(60).chain(options(30)).next();
    let pick = [60, 30].into_iter().find_map(|f| options(f).find(|&(h, f)| bpp(h, f) >= clean_bpp(f)).or_else(|| options(f).find(|&(h, f)| bpp(h, f) >= low_bpp(f))));
    let (height, fps, quality) = match pick {
        Some((h, f)) if bpp(h, f) < clean_bpp(f) => (h, f, Quality::Low),
        Some((h, f)) => (h, f, if largest == pick { Quality::Great } else { Quality::Good }),
        None => (360, 30, Quality::Poor),
    };
    Fit { height, fps, video_kbps: video_kbps as u32, audio_kbps, quality }
}

/// Whether the file can be shared as it is: small enough, H.264, MP4, one
/// sound track.
pub fn fits_already(path: &Path, info: &MediaInfo, max_bytes: u64) -> bool {
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX);
    bytes <= max_bytes && info.video_codec == "h264" && info.audio_tracks <= 1 && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
}

/// Which audio to keep: the tracks picked (audio stream numbers, mixed
/// into one), else the Master track when there is one (it is every track
/// mixed), the only track, or every track mixed down.
fn audio_args(info: &MediaInfo, picked: Option<&[usize]>) -> Vec<String> {
    if let Some(picked) = picked {
        let picked: Vec<usize> = picked.iter().copied().filter(|&i| i < info.audio_tracks as usize).collect();
        return match picked.as_slice() {
            [] => vec!["-an".into()],
            [one] => vec!["-map".into(), format!("0:a:{one}")],
            many => {
                let ins: String = many.iter().map(|i| format!("[0:a:{i}]")).collect();
                vec!["-filter_complex".into(), format!("{ins}amix=inputs={}:normalize=0:duration=longest[aout]", many.len()), "-map".into(), "[aout]".into()]
            }
        };
    }
    match (info.audio_tracks, info.audio_titles.iter().position(|t| t.eq_ignore_ascii_case("master"))) {
        (0, _) => vec!["-an".into()],
        (_, Some(i)) => vec!["-map".into(), format!("0:a:{i}")],
        (1, None) => vec!["-map".into(), "0:a:0".into()],
        (n, None) => {
            let ins: String = (0..n).map(|i| format!("[0:a:{i}]")).collect();
            vec!["-filter_complex".into(), format!("{ins}amix=inputs={n}:normalize=0:duration=longest[aout]"), "-map".into(), "[aout]".into()]
        }
    }
}

/// Make the copy. `progress` gets 0..1. On the graphics card when it can
/// (decode, scale and encode all there: several times faster than the CPU),
/// otherwise two passes on the CPU. Retries a little smaller if a result is
/// over the limit. `audio` picks which tracks to keep (see `audio_args`).
/// `output` appears only once complete.
pub fn make(input: &Path, output: &Path, info: &MediaInfo, max_bytes: u64, audio: Option<&[usize]>, cancel: &AtomicBool, progress: impl FnMut(f32)) -> Result<u64, String> {
    aside(output, |part| make_at(input, part, info, max_bytes, audio, cancel, progress))
}

/// Let `write` make a file under a temporary name beside `output`, and give
/// it the real one once complete. Nothing is left if it fails.
pub(super) fn aside(output: &Path, write: impl FnOnce(&Path) -> Result<u64, String>) -> Result<u64, String> {
    // Its own name for each copy: a cancelled one may still be stopping.
    static COPIES: AtomicU32 = AtomicU32::new(0);
    let mut part = output.as_os_str().to_owned();
    part.push(format!(".cinder-{}.part", COPIES.fetch_add(1, Ordering::Relaxed)));
    let part = PathBuf::from(part);
    UNFINISHED.lock().unwrap_or_else(|e| e.into_inner()).push(part.clone());
    let made = write(&part).and_then(|bytes| std::fs::rename(&part, output).map(|()| bytes).map_err(|e| e.to_string()));
    if made.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    UNFINISHED.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != &part);
    made
}

/// Delete unfinished copies and exports a crash left in `dir` (and the
/// folders right inside it), once untouched for `min_age`. Recordings cut
/// short (`name.mkv.part`) are not among them: those are repaired.
pub fn sweep_unfinished(dir: &Path, min_age: std::time::Duration) {
    fn ours(name: &str) -> bool {
        let Some((stem, tag)) = name.strip_suffix(".part").and_then(|n| n.rsplit_once(".cinder-")) else { return false };
        let made = [".mp4", ".mkv", ".mov", ".m4a"].iter().any(|e| stem.ends_with(e));
        made && (tag == "copy" || (!tag.is_empty() && tag.bytes().all(|b| b.is_ascii_digit())))
    }
    fn level(dir: &Path, min_age: std::time::Duration, deeper: bool) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() && deeper {
                level(&entry.path(), min_age, false);
            }
            let old = || entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a >= min_age));
            if kind.is_file() && entry.file_name().to_str().is_some_and(ours) && old() {
                tracing::info!("deleting an unfinished copy: {}", entry.path().display());
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    level(dir, min_age, true);
}

/// Copies being made right now.
static UNFINISHED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Cinder is quitting: drop the copies being made. They can be made again,
/// so quitting doesn't wait for them; their ffmpeg ends with Cinder.
pub fn abandon_all() {
    for part in UNFINISHED.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        let _ = std::fs::remove_file(part);
    }
}

#[allow(clippy::too_many_arguments)]
fn make_at(input: &Path, output: &Path, info: &MediaInfo, max_bytes: u64, audio: Option<&[usize]>, cancel: &AtomicBool, mut progress: impl FnMut(f32)) -> Result<u64, String> {
    let fit = plan(info.duration, info.height, info.fps, max_bytes);
    if gpu_can(info) {
        match make_gpu(input, output, info, max_bytes, audio, fit, cancel, &mut progress) {
            Ok(bytes) => return Ok(bytes),
            Err(e) if e == "Cancelled" => return Err(e),
            Err(e) => tracing::info!("share copy on the GPU failed ({e}); using the CPU"),
        }
    }
    make_cpu(input, output, info, max_bytes, audio, fit, cancel, &mut progress)
}

/// Whether the graphics card can do it all. HDR is converted on the CPU, as
/// few cards' drivers can.
fn gpu_can(info: &MediaInfo) -> bool {
    !info.hdr && std::env::var_os("CINDER_SHARE_CPU").is_none() && Path::new(&super::video_enc::vaapi_device()).exists()
}

/// The last filters before an 8-bit encoder. HDR is tone mapped much like
/// the player does it: untouched up to 80 % of SDR white, eased in above.
fn to_sdr(info: &MediaInfo) -> &'static str {
    if info.hdr {
        "zscale=t=linear:npl=203,format=gbrpf32le,zscale=p=bt709,tonemap=mobius:param=0.8:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p"
    } else {
        "format=yuv420p"
    }
}

/// Whether browsers and chat apps play the file as it is, starting at once:
/// an MP4 of 8-bit H.264 with at most one AAC track and its index in front.
pub fn plays_in_browsers(path: &Path, info: &MediaInfo) -> bool {
    info.video_codec == "h264" && info.plain && info.audio_tracks <= 1 && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) && index_first(path)
}

/// Whether an MP4's index (`moov`) comes before its pictures (`mdat`).
fn index_first(path: &Path) -> bool {
    use std::io::{Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut at = 0u64;
    for _ in 0..32 {
        let mut head = [0u8; 16];
        if f.seek(SeekFrom::Start(at)).is_err() || f.read_exact(&mut head).is_err() {
            return false;
        }
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            1 => u64::from_be_bytes(head[8..].try_into().expect("8 bytes")),
            n => n as u64,
        };
        match &head[4..8] {
            b"moov" => return true,
            b"mdat" => return false,
            _ if size < 8 => return false,
            _ => at = at.saturating_add(size),
        }
    }
    false
}

/// A copy that plays anywhere, at the clip's own size, frame rate and
/// quality: H.264 pictures are kept as they are, anything else is encoded
/// again close to lossless to the eye. One sound track.
pub fn web_copy(input: &Path, output: &Path, info: &MediaInfo, audio: Option<&[usize]>, cancel: &AtomicBool, mut progress: impl FnMut(f32)) -> Result<u64, String> {
    aside(output, |part| {
        let mut ways: Vec<(bool, Vec<String>)> = Vec::new();
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        if info.video_codec == "h264" && info.plain {
            ways.push((false, args(&["-c:v", "copy"])));
        } else {
            if gpu_can(info) {
                ways.push((true, args(&["-vf", "scale_vaapi=format=nv12", "-c:v", "h264_vaapi", "-rc_mode", "CQP", "-qp", "20"])));
            }
            // An odd row or column can't be stored in 4:2:0.
            let even = format!("crop=trunc(iw/2)*2:trunc(ih/2)*2,{}", to_sdr(info));
            ways.push((false, args(&["-vf", &even, "-c:v", "libx264", "-preset", "veryfast", "-crf", "18"])));
        }
        let mut result = Err("nothing to try".to_string());
        for (gpu, video) in ways {
            let mut a = args(&["-hide_banner", "-nostdin", "-y"]);
            if gpu {
                a.extend(args(&["-hwaccel", "vaapi", "-hwaccel_device", &super::video_enc::vaapi_device(), "-hwaccel_output_format", "vaapi"]));
            }
            a.extend(args(&["-i", &input.display().to_string(), "-map", "0:v:0"]));
            a.extend(audio_args(info, audio));
            a.extend(video);
            a.extend(args(&["-c:a", "aac", "-b:a", "192k", "-ac", "2", "-movflags", "+faststart", "-progress", "pipe:1", "-nostats", "-f", "mp4", &part.display().to_string()]));
            result = run(&a, info.duration, cancel, &mut progress);
            match &result {
                Ok(()) => break,
                Err(e) if e == "Cancelled" => break,
                Err(e) => tracing::info!("playable copy failed ({}): {e}", if gpu { "GPU" } else { "CPU" }),
            }
        }
        result?;
        std::fs::metadata(part).map(|m| m.len()).map_err(|e| e.to_string())
    })
}

/// Hardware encoders overshoot a little: aim under the budget.
const GPU_AIM: f64 = 0.93;

#[allow(clippy::too_many_arguments)]
fn make_gpu(input: &Path, output: &Path, info: &MediaInfo, max_bytes: u64, audio: Option<&[usize]>, mut fit: Fit, cancel: &AtomicBool, progress: &mut impl FnMut(f32)) -> Result<u64, String> {
    fit.video_kbps = (fit.video_kbps as f64 * GPU_AIM) as u32;
    let dev = super::video_enc::vaapi_device();
    for attempt in 0..3 {
        let v = fit.video_kbps;
        let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-y", "-hwaccel", "vaapi", "-hwaccel_device", &dev, "-hwaccel_output_format", "vaapi", "-i"].map(String::from).to_vec();
        a.push(input.display().to_string());
        a.extend(["-map", "0:v:0"].map(String::from));
        a.extend(audio_args(info, audio));
        a.extend(
            [
                "-vf",
                &format!("fps={},scale_vaapi=w=-2:h={}:format=nv12", fit.fps, fit.height),
                "-c:v",
                "h264_vaapi",
                "-rc_mode",
                "VBR",
                "-b:v",
                &format!("{v}k"),
                "-maxrate",
                &format!("{}k", v * 3 / 2),
                "-bufsize",
                &format!("{}k", v * 2),
                "-c:a",
                "aac",
                "-b:a",
                &format!("{}k", fit.audio_kbps),
                "-ac",
                "2",
                "-movflags",
                "+faststart",
                "-progress",
                "pipe:1",
                "-nostats",
            ]
            .map(String::from),
        );
        a.extend(["-f".into(), "mp4".into(), output.display().to_string()]);
        run(&a, info.duration, cancel, &mut *progress)?;
        let bytes = std::fs::metadata(output).map(|m| m.len()).map_err(|e| e.to_string())?;
        if bytes <= max_bytes {
            progress(1.0);
            return Ok(bytes);
        }
        tracing::info!("GPU share copy came out at {bytes} bytes (limit {max_bytes}), trying smaller (attempt {})", attempt + 1);
        fit.video_kbps = ((v as f64) * (max_bytes as f64 / bytes as f64) * 0.92) as u32;
    }
    let _ = std::fs::remove_file(output);
    Err("over the limit".into())
}

#[allow(clippy::too_many_arguments)]
fn make_cpu(input: &Path, output: &Path, info: &MediaInfo, max_bytes: u64, audio: Option<&[usize]>, mut fit: Fit, cancel: &AtomicBool, progress: &mut impl FnMut(f32)) -> Result<u64, String> {
    // Its own for each copy: two can run at once.
    static LOGS: AtomicU32 = AtomicU32::new(0);
    let log_base: PathBuf = std::env::temp_dir().join(format!("cinder-share-{}-{}", std::process::id(), LOGS.fetch_add(1, Ordering::Relaxed)));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for ext in ["-0.log", "-0.log.mbtree", "-0.log.temp", "-0.log.mbtree.temp"] {
                let _ = std::fs::remove_file(format!("{}{ext}", self.0.display()));
            }
        }
    }
    let _cleanup = Cleanup(log_base.clone());
    for attempt in 0..3 {
        let base = |pass: u32| -> Vec<String> {
            let v = fit.video_kbps;
            let mut a: Vec<String> = vec!["-hide_banner".into(), "-nostdin".into(), "-y".into(), "-i".into(), input.display().to_string(), "-map".into(), "0:v:0".into()];
            if pass == 2 {
                a.extend(audio_args(info, audio));
            }
            a.extend(
                [
                    "-vf",
                    &format!("fps={},scale=-2:{}:flags=lanczos,{}", fit.fps, fit.height, to_sdr(info)),
                    "-c:v",
                    "libx264",
                    "-preset",
                    "faster",
                    "-b:v",
                    &format!("{v}k"),
                    "-maxrate",
                    &format!("{}k", v * 3 / 2),
                    "-bufsize",
                    &format!("{}k", v * 2),
                    "-pass",
                    &pass.to_string(),
                    "-passlogfile",
                    &log_base.display().to_string(),
                    "-progress",
                    "pipe:1",
                    "-nostats",
                ]
                .map(String::from),
            );
            if pass == 1 {
                a.extend(["-an", "-f", "null", "-"].map(String::from));
            } else {
                a.extend(["-c:a", "aac", "-b:a", &format!("{}k", fit.audio_kbps), "-ac", "2", "-movflags", "+faststart"].map(String::from));
                a.extend(["-f".into(), "mp4".into(), output.display().to_string()]);
            }
            a
        };
        for pass in [1u32, 2] {
            let offset = if pass == 1 { 0.0 } else { 0.5 };
            run(&base(pass), info.duration, cancel, |p| progress(offset + p * 0.5))?;
        }
        let bytes = std::fs::metadata(output).map(|m| m.len()).map_err(|e| e.to_string())?;
        if bytes <= max_bytes {
            progress(1.0);
            return Ok(bytes);
        }
        tracing::info!("share copy came out at {bytes} bytes (limit {max_bytes}), trying smaller (attempt {})", attempt + 1);
        fit.video_kbps = ((fit.video_kbps as f64) * (max_bytes as f64 / bytes as f64) * 0.95) as u32;
    }
    let _ = std::fs::remove_file(output);
    Err("Could not get the clip under the size limit. Trim it shorter first.".into())
}

fn run(args: &[String], duration: f64, cancel: &AtomicBool, mut progress: impl FnMut(f32)) -> Result<(), String> {
    let mut cmd = Command::new(super::render::ffmpeg_program());
    // This thread waits for it below, so it ends only if Cinder does.
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    let mut child = cmd
        .args(args)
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
    for line in BufReader::new(child.stdout.take().expect("piped")).lines() {
        let Ok(line) = line else { break };
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Cancelled".into());
        }
        if let Some(v) = line.strip_prefix("out_time_us=")
            && let Ok(us) = v.trim().parse::<i64>()
            && duration > 0.0
        {
            progress(((us as f64 / 1e6) / duration).clamp(0.0, 1.0) as f32);
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let log = errors.join().unwrap_or_default();
    if !status.success() {
        return Err(log.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("ffmpeg stopped").to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn only_our_unfinished_copies_are_swept() {
        let dir = std::env::temp_dir().join(format!("cinder-unfinished-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Apex")).unwrap();
        let gone = ["a (share).mp4.cinder-0.part", "b.mp4.cinder-copy.part", "Apex/c (edit).mkv.cinder-12.part"];
        let kept = ["a.mkv", "rec.mkv.part", "Apex/rec.mp4.part", "notes.cinder-3.part", "v.mp4.cinder-old.part", "x.mp4.cinder-.part", "download.mp4.1.part"];
        for f in gone.iter().chain(&kept) {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        sweep_unfinished(&dir, std::time::Duration::from_secs(60));
        assert!(gone.iter().all(|f| dir.join(f).exists()), "just written: maybe still being made");
        sweep_unfinished(&dir, std::time::Duration::ZERO);
        assert!(gone.iter().all(|f| !dir.join(f).exists()) && kept.iter().all(|f| dir.join(f).exists()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shorter_clips_keep_more_of_the_picture() {
        let a = plan(10.0, 1440, 60.0, 20 * MB);
        assert_eq!((a.height, a.fps), (1080, 60), "{a:?}");
        let b = plan(30.0, 1440, 60.0, 10 * MB);
        assert!(b.height <= 720, "{b:?}");
        let c = plan(300.0, 1440, 60.0, 10 * MB);
        assert_eq!(c.quality, Quality::Poor);
        // Half a minute keeps its 60 fps, and so does a longer one.
        let e = plan(31.0, 1440, 120.0, 20 * MB);
        assert_eq!((e.height, e.fps, e.quality), (900, 60, Quality::Good), "{e:?}");
        assert_eq!(plan(120.0, 1440, 120.0, 20 * MB).fps, 60);
        // Never bigger or faster than the source.
        let d = plan(5.0, 720, 30.0, 500 * MB);
        assert_eq!((d.height, d.fps), (720, 30));
    }

    #[test]
    fn audio_prefers_the_master_track() {
        let info = |titles: &[&str]| MediaInfo { audio_tracks: titles.len() as u32, audio_titles: titles.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        assert_eq!(audio_args(&info(&["Game", "Master", "Mic"]), None), vec!["-map", "0:a:1"]);
        assert_eq!(audio_args(&info(&["Game"]), None), vec!["-map", "0:a:0"]);
        assert!(audio_args(&info(&["Game", "Mic"]), None)[1].contains("amix=inputs=2"));
        assert_eq!(audio_args(&info(&[]), None), vec!["-an"]);
        // Picked tracks win: one is mapped, several mixed, none is silence.
        assert_eq!(audio_args(&info(&["Master", "Game", "Mic"]), Some(&[1])), vec!["-map", "0:a:1"]);
        assert!(audio_args(&info(&["Master", "Game", "Mic"]), Some(&[1, 2]))[1].starts_with("[0:a:1][0:a:2]amix=inputs=2"));
        assert_eq!(audio_args(&info(&["Master", "Game"]), Some(&[])), vec!["-an"]);
    }
}

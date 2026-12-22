//! A real size-limited copy: two tracks in, one H.264 + AAC MP4 out, under
//! the limit.

use cinder_engine::media::{share, thumbs};
use std::process::Command;
use std::sync::atomic::AtomicBool;

#[test]
fn a_share_copy_fits_the_limit_with_one_track() {
    let dir = std::env::temp_dir().join(format!("cinder-share-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("clip.mkv");
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=60:d=6", "-f", "lavfi", "-i", "sine=f=440:d=6", "-f", "lavfi", "-i", "sine=f=880:d=6"])
        .args(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "libx264", "-b:v", "8M", "-c:a", "aac", "-metadata:s:a:0", "title=Game", "-metadata:s:a:1", "title=Mic"])
        .arg(&src)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("ffmpeg not available; skipped");
        return;
    }
    let info = thumbs::info(&src).unwrap();
    assert!(!share::fits_already(&src, &info, 1024 * 1024));
    let out = dir.join("clip (discord).mp4");
    let limit = 1024 * 1024;
    let mut last = 0.0;
    let t = std::time::Instant::now();
    let bytes = share::make(&src, &out, &info, limit, None, &AtomicBool::new(false), |p| last = p).expect("share copy");
    eprintln!("share copy: {bytes} bytes in {:?}", t.elapsed());
    assert!(bytes <= limit, "{bytes} bytes");
    assert_eq!(last, 1.0);
    let got = thumbs::info(&out).unwrap();
    assert_eq!((got.video_codec.as_str(), got.audio_tracks), ("h264", 1));
    assert!(share::fits_already(&out, &got, limit));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A 10-bit HDR HEVC clip becomes 8-bit SDR H.264 at its own size, both for
/// links (full quality) and for a size limit.
#[test]
fn hdr_becomes_plain_sdr() {
    let dir = std::env::temp_dir().join(format!("cinder-share-hdr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("clip.mkv");
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=white:s=640x360:r=30:d=1", "-f", "lavfi", "-i", "sine=d=1"])
        .args(["-vf", "zscale=t=smpte2084:m=2020_ncl:p=2020:tin=bt709:min=709:pin=709:rin=tv:r=tv:npl=203,format=yuv420p10le", "-c:v", "libx265", "-x265-params", "log-level=none", "-c:a", "aac"])
        .args(["-color_trc", "smpte2084", "-color_primaries", "bt2020", "-colorspace", "bt2020nc"])
        .arg(&src)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("ffmpeg can't make HDR here; skipped");
        return;
    }
    let info = thumbs::info(&src).unwrap();
    assert!(info.hdr && !info.plain, "{info:?}");
    let web = dir.join("web.mp4");
    share::web_copy(&src, &web, &info, None, &AtomicBool::new(false), |_| {}).unwrap();
    let small = dir.join("small.mp4");
    share::make(&src, &small, &info, 1024 * 1024, None, &AtomicBool::new(false), |_| {}).unwrap();
    for out in [&web, &small] {
        let got = thumbs::info(out).unwrap();
        assert!(got.plain && !got.hdr && got.height == 360, "{got:?}");
        assert!(share::plays_in_browsers(out, &got));
        // White stays white: not the grey that untouched PQ would give.
        let t = thumbs::poster(out, 360).unwrap();
        let mid = &t.rgba[(180 * t.width as usize + 320) * 4..][..3];
        eprintln!("{mid:?}");
        assert!(mid.iter().all(|&c| c > 185), "{mid:?}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3, "no leftovers");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Odd sizes (a cropped or imported video) can't be 4:2:0 as they are.
#[test]
fn odd_sizes_still_make_a_playable_copy() {
    let dir = std::env::temp_dir().join(format!("cinder-share-odd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("clip.mkv");
    let ok = Command::new("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=641x361:r=30:d=0.5", "-c:v", "libx264", "-pix_fmt", "yuv444p"]).arg(&src).status().is_ok_and(|s| s.success());
    if !ok {
        eprintln!("ffmpeg not available; skipped");
        return;
    }
    let out = dir.join("web.mp4");
    share::web_copy(&src, &out, &thumbs::info(&src).unwrap(), None, &AtomicBool::new(false), |_| {}).unwrap();
    assert!(share::plays_in_browsers(&out, &thumbs::info(&out).unwrap()));
    let _ = std::fs::remove_dir_all(&dir);
}

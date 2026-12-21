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

//! `cinder doctor`: a self-check to run on a new machine. Prints what Cinder
//! can see (GPU, encoders, portal, PipeWire) and can make a short real test
//! recording, so problems can be diagnosed without guessing.

use cinder_core::Config;
use cinder_engine::media::probe;
use cinder_engine::{gpu, Backend, Command, Event};
use std::time::{Duration, Instant};

pub fn run(args: &[String]) -> i32 {
    println!("{} doctor\n", cinder_core::brand::APP_DISPLAY_NAME);
    println!("Version: {}", env!("CARGO_PKG_VERSION"));
    println!("Session: WAYLAND_DISPLAY={} XDG_CURRENT_DESKTOP={}", env("WAYLAND_DISPLAY"), env("XDG_CURRENT_DESKTOP"));

    println!("\nGPUs");
    let gpus = gpu::vendors();
    if gpus.is_empty() {
        println!("  none found in /sys/class/drm");
    }
    for (card, vendor) in gpus {
        println!("  {card}: {vendor:?}");
    }
    println!("  VAAPI device: {}", cinder_engine::media::video_enc::vaapi_device());

    println!("\nEncoders (opened at 640x360 to test)");
    for r in probe::probe_all() {
        let mark = if r.ok { "ok  " } else { "--  " };
        let why = r.error.map(|e| format!("  ({e})")).unwrap_or_default();
        println!("  {mark}{:<12} {:?} {}{why}", r.ffmpeg_name, r.backend, r.codec);
    }

    println!("\nConfig: {}", Config::default_path().display());
    let config = Config::load(&Config::default_path()).unwrap_or_default();
    let p = config.capture.profile();
    println!("  preset {} -> {}x{} @ {} fps, {} via {:?}", config.capture.preset, p.width, p.height, p.fps, p.codec, p.backend);
    println!("  portal token saved: {}", config.capture.portal_restore_token.is_some());

    println!("\nFolders");
    let st = &config.storage;
    for (name, dir) in [("clips", &st.clips_dir), ("sessions", &st.sessions_dir), ("screenshots", &st.screenshots_dir)] {
        let ok = std::fs::create_dir_all(dir).is_ok() && {
            let probe = dir.join(".cinder-write-test");
            let w = std::fs::write(&probe, b"").is_ok();
            let _ = std::fs::remove_file(&probe);
            w
        };
        println!("  {}{name:<12} {}", if ok { "✓ " } else { "✗ " }, dir.display());
    }

    println!("\nDesktop");
    let on_path = |bin: &str| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()));
    println!("  {}slurp (region and window screenshots)", if on_path("slurp") { "✓ " } else { "✗ " });
    println!("  {}Hyprland IPC (window screenshots, game window detection)", if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() { "✓ " } else { "✗ " });
    let portal = std::process::Command::new("busctl")
        .args(["--user", "--no-pager", "list"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("org.freedesktop.portal.Desktop"))
        .unwrap_or(false);
    println!("  {}xdg-desktop-portal on the session bus", if portal { "✓ " } else { "✗ " });

    let secs = args.iter().position(|a| a == "--record").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<u64>().ok());
    let Some(secs) = secs else {
        println!("\nRun `cinder doctor --record 5` to make a 5 second test recording of your screen.");
        return 0;
    };
    println!("\nTest recording for {secs}s (approve the screen-share prompt if it appears)…");
    let mut cfg = config;
    cfg.capture.replay_enabled = true;
    cfg.games.detection_enabled = false;
    let (h, mut rx) = cinder_engine::spawn(cfg, Backend::Portal);
    let started = Instant::now();
    let mut recording = false;
    let mut stop_at = None;
    loop {
        if started.elapsed() > Duration::from_secs(secs + 60) {
            println!("  timed out");
            return 1;
        }
        match rx.try_recv() {
            Ok(Event::Status(s)) => {
                if !recording && s.encoder != "Starting…" && s.encoder != "Idle" && s.buffered > Duration::from_millis(500) {
                    println!("  capturing with {}", s.encoder);
                    h.send(Command::StartRecording);
                    recording = true;
                    stop_at = Some(Instant::now() + Duration::from_secs(secs));
                }
            }
            Ok(Event::RecordingSaved { path, bytes, duration, .. }) => {
                println!("  saved {} ({:.1}s, {} bytes)", path.display(), duration.as_secs_f32(), bytes);
                h.send(Command::Shutdown);
                return 0;
            }
            Ok(Event::PortalToken(t)) => {
                let mut c = Config::load(&Config::default_path()).unwrap_or_default();
                c.capture.portal_restore_token = Some(t);
                let _ = c.save(&Config::default_path());
            }
            Ok(Event::Error(e)) => println!("  error: {e}"),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
        if stop_at.is_some_and(|t| Instant::now() >= t) {
            h.send(Command::StopRecording);
            stop_at = None;
        }
    }
}

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| "(unset)".into())
}

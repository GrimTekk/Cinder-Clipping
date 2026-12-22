//! Renders a real timeline through ffmpeg: two sources with different sizes,
//! rates and track counts, a split, a speed change, music and motion blur.

use cinder_core::config::Container;
use cinder_core::timeline::{AudioMode, Timeline};
use cinder_engine::media::{player, render, thumbs};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn make(path: &Path, args: &[&str]) {
    let ok = Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).arg(path).status().map(|s| s.success()).unwrap_or(false);
    assert!(ok, "could not make {}", path.display());
}

#[test]
fn renders_a_timeline() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not installed, skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cinder-render-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.mkv");
    let b = dir.join("b.mp4");
    let m = dir.join("music.ogg");
    // Two audio tracks at 120 fps.
    make(&a, &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=120:duration=3", "-f", "lavfi", "-i", "sine=frequency=440:duration=3", "-f", "lavfi", "-i", "sine=frequency=660:duration=3", "-map", "0", "-map", "1", "-map", "2", "-c:v", "libx264", "-g", "120", "-c:a", "libopus"]);
    // Smaller, 30 fps, one track.
    make(&b, &["-f", "lavfi", "-i", "mandelbrot=size=160x120:rate=30", "-f", "lavfi", "-i", "sine=frequency=220", "-t", "2", "-c:v", "libx264", "-c:a", "aac"]);
    make(&m, &["-f", "lavfi", "-i", "sine=frequency=330:duration=5", "-c:a", "libvorbis"]);

    // Outlines and exact frames for the Editor.
    let wave = thumbs::waveform(&a, 1, 20).unwrap();
    assert!(wave.len() >= 59 && wave.len() <= 61, "{}", wave.len());
    assert!(wave[10..50].iter().all(|&p| p > 0.1), "sine (amplitude 1/8) should show: {:?}", &wave[..20]);
    assert!(thumbs::waveform(&b, 1, 20).is_err());
    let f = thumbs::frame_at(&a, 1.5, 90).unwrap();
    assert!((f.at - 1.5).abs() < 0.02, "{}", f.at);
    assert_eq!((f.width, f.height), (160, 90));

    let mut tl = Timeline::default();
    let ia = thumbs::info(&a).unwrap();
    assert_eq!(ia.audio_tracks, 2);
    tl.add_clip(a.clone(), ia.duration, ia.width, ia.height, ia.fps, ia.audio_tracks);
    let ib = thumbs::info(&b).unwrap();
    tl.add_clip(b.clone(), ib.duration, ib.width, ib.height, ib.fps, ib.audio_tracks);
    let right = tl.split_at(1.0).unwrap();
    tl.set_speed(right, 2.0); // 2 s of source in 1 s
    tl.add_music(m, 5.0, 0.5);
    tl.export.fps = Some(30);
    tl.export.motion_blur.enabled = true;
    tl.export.quality = cinder_core::timeline::ExportQuality::Draft;
    let expect = tl.duration();
    assert!((expect - 4.0).abs() < 0.05, "{expect}");

    for (container, audio, ext) in [(Container::Mp4, AudioMode::Tracks, "mp4"), (Container::Mkv, AudioMode::Mix, "mkv")] {
        tl.export.container = container;
        tl.export.sound = Some(audio);
        let out = dir.join(format!("out.{ext}"));
        let plan = render::plan(&tl, &out).unwrap();
        let mut last = 0.0;
        render::run(&plan, |p| last = p, &AtomicBool::new(false)).unwrap_or_else(|e| panic!("{e}\n{}", plan.graph));
        assert!(last > 0.9, "progress reached {last}");
        let info = thumbs::info(&out).unwrap();
        assert_eq!((info.width, info.height), (320, 180));
        assert!((info.fps - 30.0).abs() < 0.5, "{}", info.fps);
        assert!((info.duration - expect).abs() < 0.25, "{} vs {expect}", info.duration);
        assert_eq!(info.audio_tracks, if audio == AudioMode::Tracks { 2 } else { 1 });
    }

    // The keystroke overlay burns in through the subtitle renderer.
    {
        use cinder_core::overlay::{KeyEvent, KeyTrack, Overlay};
        let keys = KeyTrack { events: vec![KeyEvent { t: 0.2, code: 17, down: true }, KeyEvent { t: 0.9, code: 17, down: false }] };
        keys.save(&a).unwrap();
        let mut k = tl.clone();
        k.export.keys = true;
        k.export.container = Container::Mkv;
        k.export.sound = Some(AudioMode::Mix);
        let out = dir.join("keys.mkv");
        let burn = render::Burn { overlay: Overlay { enabled: true, ..Overlay::default() }, accent: 0xFF5A2C, titles: Vec::new() };
        let plan = render::plan_with(&k, &out, Some(&burn)).unwrap();
        assert!(plan.graph.contains("ass=filename="), "{}", plan.graph);
        render::run(&plan, |_| {}, &AtomicBool::new(false)).unwrap_or_else(|e| panic!("{e}\n{}", plan.graph));
        assert!(thumbs::info(&out).unwrap().duration > 3.5);
        assert!(!plan.ass_file.as_ref().unwrap().0.exists(), "the script is removed afterwards");
    }

    // Playback from 2.5 s walks the split, sped-up clip and the second file in order.
    let segs = std::sync::Arc::new(player::segments(&tl));
    assert_eq!(segs.len(), 3);
    let (tx, rx) = std::sync::mpsc::sync_channel(2);
    let previewer = player::Previewer::spawn(1080, 60.0, move |o| tx.send(o).is_ok());
    let started = std::time::Instant::now();
    previewer.send(player::Request::Play { segments: segs.clone(), from: 2.5, token: 7, audio: None });
    // Frames wait in the queue; take them as a 60 Hz screen would.
    let mut seen = Vec::new();
    loop {
        let now = std::time::Instant::now();
        if let Some((_, frame)) = previewer.queue().take(7, player::present_by(now)) {
            // Each source at its own native size (320x180 and 160x120), as NV12.
            let (w, h) = (frame.width as usize, frame.height as usize);
            assert!(matches!((w, h), (320, 180) | (160, 120)), "{w}x{h}");
            assert!(matches!(frame.layout, cinder_engine::media::frame::Layout::Nv12(_)));
            assert_eq!(frame.planes.len(), 2);
            assert_eq!(frame.planes[0].len(), w * h);
            assert_eq!(frame.planes[1].len(), w * h / 2);
            seen.push(frame.at);
        }
        match rx.recv_timeout(std::time::Duration::from_micros(16_667)) {
            Ok(player::Output::Ended { token }) => {
                assert_eq!(token, 7);
                break;
            }
            Ok(other) => panic!("unexpected {other:?}"),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(e) => panic!("{e}"),
        }
        assert!(started.elapsed().as_secs() < 10, "playback never ended");
    }
    let took = started.elapsed().as_secs_f64();
    assert!(seen.windows(2).all(|w| w[1] > w[0]), "{seen:?}");
    assert!(seen.first().unwrap() - 2.5 < 0.1 && *seen.last().unwrap() > 3.8, "{seen:?}");
    assert!((1.2..2.5).contains(&took), "played 1.5 s in {took}");
    // 120 fps footage at 2x is shown at the screen's 60 Hz, then the 30 fps
    // file frame by frame: well beyond the old 30 fps preview.
    assert!(seen.len() >= 45, "only {} frames", seen.len());

    // Seeking shows the exact frame, forward and back, from the open decoder.
    for (i, at) in [1.0, 1.4, 0.2, 3.3].into_iter().enumerate() {
        previewer.send(player::Request::Show { segments: segs.clone(), at, token: 100 + i as u64 });
        match rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap() {
            player::Output::Frame { token, frame } => {
                assert_eq!(token, 100 + i as u64);
                assert!((frame.at - at).abs() < 0.05, "asked {at}, got {}", frame.at);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    // Past the end there is nothing to show.
    previewer.send(player::Request::Show { segments: segs.clone(), at: 99.0, token: 200 });
    assert!(matches!(rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), player::Output::Frame { .. } | player::Output::Empty { .. }));
    drop(previewer);

    // Preview sound: the whole timeline mixes to exactly its length, the
    // 2x part keeps its pitch, and the music lane is heard where it sits.
    use cinder_engine::media::preview_audio::{AudioPlan, TimelineMixer, RATE};
    let plan = std::sync::Arc::new(AudioPlan::of(&tl, 1.0));
    let mut mixer = TimelineMixer::new(plan, segs.clone(), 0.0);
    let mut all: Vec<f32> = Vec::new();
    while let Some(b) = mixer.next_block() {
        all.extend(b);
    }
    let secs = all.len() as f64 / 2.0 / RATE as f64;
    assert!((secs - tl.duration()).abs() < 0.03, "mixed {secs} s of a {} s timeline", tl.duration());
    let rms = |a: f64, b: f64| {
        let s = &all[(a * RATE as f64) as usize * 2..(b * RATE as f64) as usize * 2];
        (s.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt()
    };
    assert!(rms(0.1, 0.9) > 0.05, "clip sound at the start: {}", rms(0.1, 0.9));
    assert!(rms(1.1, 1.9) > 0.05, "sped-up part still has sound: {}", rms(1.1, 1.9));
    // The music (from 0.5 s) adds to the clip sound.
    let mut quiet = TimelineMixer::new(std::sync::Arc::new(AudioPlan { music: vec![], ..AudioPlan::of(&tl, 1.0) }), segs.clone(), 0.0);
    let mut no_music: Vec<f32> = Vec::new();
    while let Some(b) = quiet.next_block() {
        no_music.extend(b);
    }
    assert!(all[(2 * RATE as usize) * 2..(3 * RATE as usize) * 2] != no_music[(2 * RATE as usize) * 2..(3 * RATE as usize) * 2]);

    // Cancelling removes the partial file.
    let out = dir.join("cancel.mp4");
    let plan = render::plan(&tl, &out).unwrap();
    let err = render::run(&plan, |_| {}, &AtomicBool::new(true)).unwrap_err();
    assert!(err.contains("cancel"), "{err}");
    assert!(!out.exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// Transitions keep the length, cross the sound over at a steady loudness,
/// and hold the edge where a clip has nothing left.
#[test]
fn transitions_keep_time_and_loudness() {
    use cinder_core::timeline::TransitionKind;
    use cinder_engine::media::preview_audio::{AudioPlan, TimelineMixer};
    use std::sync::Arc;
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not installed, skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cinder-transitions-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("a.mkv"), dir.join("b.mkv"));
    for (f, hz) in [(&a, 440), (&b, 1130)] {
        make(f, &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=60:duration=4", "-f", "lavfi", "-i", &format!("sine=frequency={hz}:duration=4"), "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "pcm_s16le"]);
    }
    let mut tl = Timeline::default();
    let first = tl.add_clip(a.clone(), 4.0, 320, 180, 60.0, 1);
    let second = tl.add_clip(b.clone(), 4.0, 320, 180, 60.0, 1);
    let third = tl.add_clip(a, 4.0, 320, 180, 60.0, 1);
    tl.set_out(first, 2.0);
    tl.set_in(second, 1.0);
    tl.set_out(second, 3.0);
    tl.set_speed(third, 2.0); // 2 s, from its file's very start: held, and silent, before it
    for (i, kind) in [(1, TransitionKind::Crossfade), (2, TransitionKind::Slide)] {
        let t = tl.add_transition(i, kind).unwrap();
        tl.set_transition(t, 0.4, 0.4);
    }
    tl.export.container = Container::Mkv;
    tl.export.sound = Some(AudioMode::Mix);
    let out = dir.join("out.mkv");
    let plan = render::plan(&tl, &out).unwrap();
    render::run(&plan, |_| {}, &AtomicBool::new(false)).unwrap_or_else(|e| panic!("{e}\n{}", plan.graph));
    let info = thumbs::info(&out).unwrap();
    assert!((tl.duration() - 6.0).abs() < 1e-9 && (info.duration - 6.0).abs() < 0.05, "{}", info.duration);

    let pcm = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&out).args(["-f", "f32le", "-ac", "2", "-ar", "48000", "-"]).output().unwrap().stdout;
    let export: Vec<f32> = pcm.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let mut mixer = TimelineMixer::new(Arc::new(AudioPlan::of(&tl, 1.0)), Arc::new(player::segments(&tl)), 0.0);
    let preview: Vec<f32> = std::iter::from_fn(|| mixer.next_block()).flatten().collect();
    assert!((preview.len() as f64 / 96000.0 - 6.0).abs() < 0.01);
    let loud = |v: &[f32], t: f64| {
        let w = &v[(t * 48000.0) as usize * 2..((t + 0.1) * 48000.0) as usize * 2];
        (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt()
    };
    let plain = loud(&export, 1.0);
    for t in [1.65, 1.95, 2.25, 3.0, 5.0] {
        let (e, p) = (loud(&export, t), loud(&preview, t));
        assert!((e / plain - 1.0).abs() < 0.08, "the export at {t}: {e} against {plain}");
        assert!((p / e - 1.0).abs() < 0.08, "the preview at {t}: {p} against {e}");
    }
    // The third clip has no sound before its start; the second fades out.
    let (e, p) = (loud(&export, 3.85), loud(&preview, 3.85));
    assert!(e < plain * 0.95 && (p / e - 1.0).abs() < 0.1, "{p} {e}");
    // Started in the middle of one, the preview has both sounds too.
    let mut mid = TimelineMixer::new(Arc::new(AudioPlan::of(&tl, 1.0)), Arc::new(player::segments(&tl)), 1.95);
    let late: Vec<f32> = std::iter::from_fn(|| mid.next_block()).take(12).flatten().collect();
    assert!((loud(&late, 0.0) / plain - 1.0).abs() < 0.1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Untrimmed clips have nothing past the cut: the outgoing one's last picture
/// is held, however often it is asked for, and also while playing.
#[test]
fn transitions_hold_the_last_picture() {
    use cinder_core::timeline::TransitionKind;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not installed, skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cinder-hold-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.mkv");
    make(&a, &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=60:duration=1", "-c:v", "libx264", "-preset", "ultrafast"]);
    // (before, after): across the cut, and wholly after it.
    for (before, after) in [(0.3, 0.3), (0.0, 0.4)] {
        let mut tl = Timeline::default();
        tl.add_clip(a.clone(), 1.0, 320, 180, 60.0, 0);
        tl.add_clip(a.clone(), 1.0, 320, 180, 60.0, 0);
        let t = tl.add_transition(1, TransitionKind::Crossfade).unwrap();
        tl.set_transition(t, before, after);
        let segments = Arc::new(player::segments(&tl));
        let (tx, rx) = std::sync::mpsc::channel();
        let p = player::Previewer::spawn(1080, 240.0, move |o| tx.send(o).is_ok());
        for (token, at) in [(1, 1.1), (2, 1.1), (3, 1.2), (4, 1.25)] {
            p.send(player::Request::Show { segments: segments.clone(), at, token });
            match rx.recv_timeout(Duration::from_secs(20)).expect("an answer") {
                player::Output::Frame { frame, .. } => assert!(frame.mix.is_some(), "{at}"),
                o => panic!("nothing shown at {at}, time {token}: {o:?}"),
            }
        }
        p.send(player::Request::Play { segments, from: 0.5, token: 9, audio: None });
        let began = Instant::now();
        let mut seen = Vec::new();
        while began.elapsed() < Duration::from_secs(10) {
            if let Some((_, f)) = p.queue().take(9, Instant::now()) {
                seen.push((f.at, f.mix.is_some()));
            }
            match rx.try_recv() {
                Ok(player::Output::Ended { .. }) => break,
                Ok(player::Output::Error { message, .. }) => panic!("{message}"),
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        // (Not every frame: other tests may be keeping the computer busy.)
        let mixed = seen.iter().filter(|s| s.1).count();
        assert!(mixed >= 4, "({before}, {after}): {mixed} of {} frames were in the transition", seen.len());
        assert!(seen.iter().all(|(at, m)| !m || (*at > 0.99 - before && *at < 1.01 + after)), "{seen:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// One track cut up, turned down, faded and slowed: the export and the
/// preview keep the same parts of it, and the other track plays whole.
#[test]
fn a_track_cut_up_is_heard_the_same_in_preview_and_export() {
    use cinder_core::pieces::whole_id;
    use cinder_engine::media::preview_audio::{AudioPlan, TimelineMixer};
    use std::sync::Arc;
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not installed, skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cinder-pieces-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.mkv");
    make(&a, &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=6", "-f", "lavfi", "-i", "sine=frequency=440:duration=6", "-f", "lavfi", "-i", "sine=frequency=1200:duration=6", "-map", "0", "-map", "1", "-map", "2", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "pcm_s16le"]);
    let mut tl = Timeline::default();
    let clip = tl.add_clip(a, 6.0, 320, 180, 30.0, 2);
    tl.set_in(clip, 1.0);
    // Track 1: 0-1 as it is, 1-2 gone, 2-3 at -12 dB, then a 1 s fade out.
    let mid = tl.split_item(whole_id(clip, 0), 1.0).unwrap();
    let low = tl.split_item(mid, 2.0).unwrap();
    let last = tl.split_item(low, 3.0).unwrap();
    tl.remove(mid);
    tl.set_piece_gain(low, -12.0);
    tl.set_piece_fade(last, false, 1.0);
    // Track 2 silent, so only the first is measured.
    tl.lanes[1].muted = true;
    tl.export.sound = Some(AudioMode::Mix);
    tl.export.container = Container::Mkv;
    for speed in [1.0, 2.0] {
        tl.set_speed(clip, speed);
        let out = dir.join("out.mkv");
        let plan = render::plan(&tl, &out).unwrap();
        render::run(&plan, |_| {}, &AtomicBool::new(false)).unwrap_or_else(|e| panic!("{e}\n{}", plan.graph));
        let pcm = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&out).args(["-f", "f32le", "-ac", "2", "-ar", "48000", "-"]).output().unwrap().stdout;
        let export: Vec<f32> = pcm.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let mut mixer = TimelineMixer::new(Arc::new(AudioPlan::of(&tl, 1.0)), Arc::new(player::segments(&tl)), 0.0);
        let preview: Vec<f32> = std::iter::from_fn(|| mixer.next_block()).flatten().collect();
        // Around source second `t` of the timeline at 1x.
        let loud = |v: &[f32], t: f64| {
            let w = &v[((t - 0.1) / speed * 48000.0) as usize * 2..((t + 0.1) / speed * 48000.0) as usize * 2];
            (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt()
        };
        let plain = loud(&export, 0.5);
        assert!(plain > 0.05);
        for (t, want) in [(0.5, 1.0), (0.85, 1.0), (1.15, 0.0), (1.85, 0.0), (2.15, 0.25), (2.85, 0.25), (3.5, if speed > 1.0 { 0.75 } else { 1.0 }), (4.5, if speed > 1.0 { 0.25 } else { 0.5 })] {
            let (e, p) = (loud(&export, t) / plain, loud(&preview, t) / plain);
            // At 2x the one-second fade is two seconds of the file long.
            assert!((e - want).abs() < 0.08 && (p - want).abs() < 0.08, "at {t}, {speed}x: export {e}, preview {p}, wanted {want}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whatever the rate and codec, and wherever the clip starts in its file, the
/// preview's sound is on time and lasts to the end.
#[test]
fn preview_sound_is_on_time_to_the_end() {
    use cinder_engine::media::preview_audio::{AudioPlan, TimelineMixer};
    use std::sync::Arc;
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not installed, skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cinder-ontime-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (codec, rate, ext) in [("pcm_s16le", "44100", "mkv"), ("libopus", "48000", "mkv"), ("aac", "48000", "mp4")] {
        let f = dir.join(format!("{codec}.{ext}"));
        // A beep at 3 s, and another from 5.8 s to the end.
        make(&f, &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=6", "-f", "lavfi", "-i", &format!("aevalsrc='0.8*sin(2*PI*1000*t)*(between(t,3,3.05)+gte(t,5.8))':d=6:s={rate}"), "-c:v", "libx264", "-preset", "ultrafast", "-g", "30", "-c:a", codec]);
        for start in [0.0, 1.0, 2.3] {
            let mut tl = Timeline::default();
            let c = tl.add_clip(f.clone(), 6.0, 320, 180, 30.0, 1);
            tl.set_in(c, start);
            let mut m = TimelineMixer::new(Arc::new(AudioPlan::of(&tl, 1.0)), Arc::new(player::segments(&tl)), 0.0);
            let v: Vec<f32> = std::iter::from_fn(|| m.next_block()).flatten().collect();
            let time = |i: usize| i as f64 / 96_000.0 + start;
            let first = time(v.iter().position(|x| x.abs() > 0.3).unwrap());
            let last = time(v.iter().rposition(|x| x.abs() > 0.3).unwrap());
            assert!((first - 3.0).abs() < 0.008, "{codec} from {start}: the beep is at {first}");
            assert!(last > 5.97, "{codec} from {start}: ends at {last}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

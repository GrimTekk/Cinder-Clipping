//! Animated test pattern, used by the simulated backend and tests.

use super::{FrameSink, SourceEvent};
use crate::media::RawVideoFrame;
use std::time::{Duration, Instant};

pub fn run(sink: FrameSink, width: u32, height: u32, fps: u32, epoch: Instant) {
    std::thread::Builder::new()
        .name("cinder-pattern".into())
        .spawn(move || {
            sink.event(SourceEvent::Started(None));
            let frame_time = Duration::from_secs_f64(1.0 / fps.max(1) as f64);
            let mut n: u32 = 0;
            let mut next = Instant::now();
            while !sink.stopped() {
                if !sink.active() {
                    std::thread::sleep(Duration::from_millis(50));
                    next = Instant::now();
                    continue;
                }
                let mut data = sink.pool.get((width * height * 4) as usize);
                let bar = (n * 4) % width;
                for y in 0..height {
                    for x in 0..width {
                        let i = ((y * width + x) * 4) as usize;
                        let on_bar = x.abs_diff(bar) < 12;
                        data[i] = if on_bar { 255 } else { (x * 255 / width) as u8 };
                        data[i + 1] = if on_bar { 92 } else { (y * 255 / height) as u8 };
                        data[i + 2] = if on_bar { 124 } else { 40 };
                        data[i + 3] = 255;
                    }
                }
                let pts_us = epoch.elapsed().as_micros() as i64;
                sink.push(RawVideoFrame::bgrx(width, height, (width * 4) as usize, data, pts_us));
                n = n.wrapping_add(1);
                next += frame_time;
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        })
        .expect("spawn pattern thread");
}

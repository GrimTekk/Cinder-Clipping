//! Simulated audio: a soft chord for "game", a burst pattern for "mic" and a
//! slow pad for "external". Used by the simulated backend and tests.

use super::{SourceQueue, Track};
use crate::media::audio_enc::SAMPLE_RATE;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn run(queues: Vec<SourceQueue>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("cinder-tone".into())
        .spawn(move || {
            let mut t: u64 = 0;
            let start = Instant::now();
            let block = (SAMPLE_RATE / 100) as u64;
            while !stop.load(Ordering::Relaxed) {
                for q in &queues {
                    let mut buf = Vec::with_capacity(block as usize * 2);
                    for i in 0..block {
                        let s = (t + i) as f32 / SAMPLE_RATE as f32;
                        let v = match q.track {
                            Track::Game => {
                                let env = 0.6 + 0.4 * (s * 0.7).sin();
                                0.12 * env * ((s * 220.0 * std::f32::consts::TAU).sin() + 0.6 * (s * 277.2 * std::f32::consts::TAU).sin())
                            }
                            Track::Mic => {
                                let talking = (s * 0.5).sin() > 0.2;
                                if talking { 0.15 * (s * 180.0 * std::f32::consts::TAU).sin() * (s * 6.0).sin().abs() } else { 0.0 }
                            }
                            Track::App(i) => 0.05 / (1.0 + i as f32) * (s * 330.0 * std::f32::consts::TAU).sin(),
                            Track::Master => 0.0,
                        };
                        buf.extend([v, v]);
                    }
                    q.push(&buf);
                }
                t += block;
                let due = start + Duration::from_micros(t * 1_000_000 / SAMPLE_RATE as u64);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
        })
        .expect("spawn tone thread");
}

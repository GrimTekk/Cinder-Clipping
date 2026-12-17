//! PipeWire audio capture for the Game, Mic and Comms tracks.
//!
//! - All system audio: one stream on the default sink's monitor feeds Game.
//! - App isolation: the registry is watched for application output streams
//!   (`Stream/Output/Audio`). Each one whose binary or app name matches a
//!   track's list gets its own capture stream linked straight to it, so
//!   anything not chosen (browser tabs, notifications) is never recorded.
//!   Apps that start later are picked up automatically.
//! - Mic: the default source, or the chosen device.

use super::{SourceQueue, Track};
use pipewire as pw;
use pw::spa;
use pw::spa::pod::Pod;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Apps that are never counted as "the game" when isolating without an explicit list.
const NEVER_GAME: [&str; 16] = [
    "firefox", "librewolf", "zen", "chromium", "chrome", "brave", "vivaldi", "opera", "thunderbird", "electron", "notify",
    "dunst", "mako", "swaync", "obs", "cinder",
];

#[derive(Debug, Clone, PartialEq)]
pub struct AudioRouting {
    pub isolate: bool,
    /// Lower-case names for the Game track; empty = everything except comms and NEVER_GAME.
    pub game_apps: Vec<String>,
    pub comms_apps: Vec<String>,
    pub comms_enabled: bool,
    pub mic_enabled: bool,
    pub mic_device: Option<String>,
}

fn matches(list: &[String], binary: &str, app: &str) -> bool {
    let (b, a) = (binary.to_ascii_lowercase(), app.to_ascii_lowercase());
    list.iter().any(|m| {
        let m = m.to_ascii_lowercase();
        !m.is_empty() && (b.contains(&m) || a.contains(&m))
    })
}

/// Which track an application stream belongs to, if any.
pub fn route_app(r: &AudioRouting, binary: &str, app: &str) -> Option<Track> {
    if r.comms_enabled && matches(&r.comms_apps, binary, app) {
        return Some(Track::Comms);
    }
    if !r.isolate {
        return None; // system mode records the sink monitor instead
    }
    if r.game_apps.is_empty() {
        let never: Vec<String> = NEVER_GAME.iter().map(|s| s.to_string()).collect();
        if matches(&never, binary, app) || matches(&r.comms_apps, binary, app) {
            return None;
        }
        return Some(Track::Game);
    }
    matches(&r.game_apps, binary, app).then_some(Track::Game)
}

pub fn run(routing: AudioRouting, queues: Arc<super::MixerControls>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("cinder-pw-audio".into())
        .spawn(move || {
            if let Err(e) = main(routing, queues, stop) {
                tracing::error!("PipeWire audio failed: {e}");
            }
        })
        .expect("spawn audio thread");
}

pub(crate) fn audio_params() -> Vec<u8> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(crate::media::audio_enc::SAMPLE_RATE);
    info.set_channels(2);
    let mut pos = [0; spa::param::audio::MAX_CHANNELS];
    pos[0] = libspa_sys::SPA_AUDIO_CHANNEL_FL;
    pos[1] = libspa_sys::SPA_AUDIO_CHANNEL_FR;
    info.set_position(pos);
    let obj = spa::pod::Object {
        type_: libspa_sys::SPA_TYPE_OBJECT_Format,
        id: libspa_sys::SPA_PARAM_EnumFormat,
        properties: info.into(),
    };
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &spa::pod::Value::Object(obj))
        .expect("serialise audio format")
        .0
        .into_inner()
}

struct Capture {
    _stream: pw::stream::StreamRc,
    _listener: pw::stream::StreamListener<()>,
}

fn open_capture(core: &pw::core::CoreRc, name: &str, props: pw::properties::PropertiesBox, queue: SourceQueue) -> Result<Capture, pw::Error> {
    let stream = pw::stream::StreamRc::new(core.clone(), name, props)?;
    let listener = stream
        .add_local_listener_with_user_data(())
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let Some(d) = datas.first_mut() else { return };
            let size = d.chunk().size() as usize;
            let offset = d.chunk().offset() as usize;
            let Some(bytes) = d.data() else { return };
            let end = (offset + size).min(bytes.len());
            let samples: Vec<f32> =
                bytes[offset.min(end)..end].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            queue.push(&samples);
        })
        .register()?;
    let values = audio_params();
    let mut params = [Pod::from_bytes(&values).ok_or(pw::Error::CreationFailed)?];
    stream.connect(
        spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    )?;
    Ok(Capture { _stream: stream, _listener: listener })
}

fn base_props(app_label: &str) -> pw::properties::PropertiesBox {
    pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Production",
        *pw::keys::APP_NAME => cinder_core::brand::APP_DISPLAY_NAME,
        *pw::keys::NODE_NAME => app_label,
        *pw::keys::NODE_LATENCY => "480/48000",
    }
}

fn main(routing: AudioRouting, controls: Arc<super::MixerControls>, stop: Arc<AtomicBool>) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let mut fixed: Vec<Capture> = Vec::new();
    let mine: RefCell<Vec<SourceQueue>> = RefCell::new(Vec::new());
    let new_queue = |t: Track| {
        let q = SourceQueue::new(t);
        controls.add(q.clone());
        mine.borrow_mut().push(q.clone());
        q
    };

    if !routing.isolate {
        let mut props = base_props("cinder-system-audio");
        props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
        fixed.push(open_capture(&core, "cinder-system-audio", props, new_queue(Track::Game))?);
    }
    if routing.mic_enabled {
        let mut props = base_props("cinder-mic");
        if let Some(dev) = &routing.mic_device {
            props.insert(*pw::keys::TARGET_OBJECT, dev.as_str());
        }
        fixed.push(open_capture(&core, "cinder-mic", props, new_queue(Track::Mic))?);
    }

    // Per-application captures, keyed by the app stream's global id, with
    // the queue each one feeds (unregistered when the app goes away).
    let per_app: Rc<RefCell<HashMap<u32, (Capture, SourceQueue)>>> = Rc::new(RefCell::new(HashMap::new()));
    let per_app_add = per_app.clone();
    let per_app_rm = per_app.clone();
    let core_for_reg = core.clone();
    let controls_for_reg = controls.clone();
    let controls_rm = controls.clone();
    let routing_for_reg = routing.clone();
    let _reg_listener = registry
        .add_listener_local()
        .global(move |g| {
            let Some(props) = g.props else { return };
            if props.get(*pw::keys::MEDIA_CLASS) != Some("Stream/Output/Audio") {
                return;
            }
            let binary = props.get(*pw::keys::APP_PROCESS_BINARY).unwrap_or("");
            let app = props.get(*pw::keys::APP_NAME).unwrap_or("");
            let Some(track) = route_app(&routing_for_reg, binary, app) else { return };
            let Some(serial) = props.get(*pw::keys::OBJECT_SERIAL) else { return };
            let label = format!("cinder-{}-{}", track.title().to_ascii_lowercase(), g.id);
            let mut p = base_props(&label);
            p.insert(*pw::keys::TARGET_OBJECT, serial);
            let q = SourceQueue::new(track);
            match open_capture(&core_for_reg, &label, p, q.clone()) {
                Ok(c) => {
                    tracing::info!("capturing {binary} ({app}) into {}", track.title());
                    controls_for_reg.add(q.clone());
                    per_app_add.borrow_mut().insert(g.id, (c, q));
                }
                Err(e) => tracing::warn!("could not capture {binary}: {e}"),
            }
        })
        .global_remove(move |id| {
            if let Some((_, q)) = per_app_rm.borrow_mut().remove(&id) {
                controls_rm.remove(&q);
            }
        })
        .register();

    let ml = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop.load(Ordering::Relaxed) {
            ml.quit();
        }
    });
    timer.update_timer(Some(Duration::from_millis(100)), Some(Duration::from_millis(100))).into_result()?;
    mainloop.run();
    drop(fixed);
    // This capture side is gone; its queues must not feed the mixer. Only
    // our own are removed, so a replacement capture that already started
    // keeps its queues.
    for (_, (_, q)) in per_app.borrow_mut().drain() {
        controls.remove(&q);
    }
    for q in mine.borrow().iter() {
        controls.remove(q);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routing(isolate: bool, game: &[&str]) -> AudioRouting {
        AudioRouting {
            isolate,
            game_apps: game.iter().map(|s| s.to_string()).collect(),
            comms_apps: vec!["discord".into(), "spotify".into()],
            comms_enabled: true,
            mic_enabled: false,
            mic_device: None,
        }
    }

    #[test]
    fn routes_comms_in_both_modes() {
        assert_eq!(route_app(&routing(false, &[]), "Discord", ""), Some(Track::Comms));
        assert_eq!(route_app(&routing(true, &[]), "", "spotify"), Some(Track::Comms));
    }

    #[test]
    fn system_mode_ignores_other_apps() {
        assert_eq!(route_app(&routing(false, &[]), "wine64-preloader", ""), None);
    }

    #[test]
    fn isolation_without_list_takes_everything_but_browsers() {
        let r = routing(true, &[]);
        assert_eq!(route_app(&r, "wine64-preloader", "Elden Ring"), Some(Track::Game));
        assert_eq!(route_app(&r, "firefox", "Firefox"), None);
    }

    #[test]
    fn isolation_with_list_is_strict() {
        let r = routing(true, &["cs2"]);
        assert_eq!(route_app(&r, "cs2", ""), Some(Track::Game));
        assert_eq!(route_app(&r, "steam", ""), None);
    }
}

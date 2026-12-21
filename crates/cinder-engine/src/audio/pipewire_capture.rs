//! PipeWire audio capture for the Game, Mic and per-app tracks.
//!
//! Where each track's sound comes from:
//!
//! - **Game**: the running games (detected or added), several at once.
//!   Every application output stream is captured on its own; whether one
//!   belongs to a game is decided live by the mixer as games start and stop
//!   (see `MixerControls::live_game`). Sound from anything else that has no
//!   track of its own is not recorded.
//! - **App tracks**: each app on the app-track list, on its own track.
//! - **Mic**: the default input, or the chosen device.
//!
//! ## Isolation
//!
//! The tracks are disjoint: no source can reach two of them, and the
//! microphone can reach only the Mic track. Three layers make that hold
//! whatever the session manager (WirePlumber, or anything else) decides:
//!
//! 1. **Own identity per capture.** Each stream has its own `node.name`,
//!    `media.name` and `application.id`, and no shared `media.role`. Session
//!    managers remember where a stream was linked, keyed by the first of
//!    role, application id or name. With every Cinder stream sharing one key,
//!    the desktop capture inherited the microphone target that the mic
//!    capture had once been given and recorded the mic, even with the mic
//!    switched off (twice into Master, via Game, and three times with the
//!    mic on). Restoring saved targets and volumes is also switched off.
//! 2. **No fallbacks.** A per-app capture never falls back to, or is moved
//!    to, another node when its app goes away (`node.dont-fallback`,
//!    `node.dont-reconnect`, `node.dont-move`); the desktop capture never
//!    falls back to an input. A capture with nothing to hear stays silent.
//! 3. **Link watchdog.** Every link into one of our capture nodes is
//!    checked against what that node may hear: output monitors for the
//!    desktop capture, exactly one application for a per-app capture, and
//!    inputs for the mic. A foreign link blocks the capture (its samples
//!    are thrown away) until it is gone, and is destroyed.
//!
//! Cinder's own playback (the editor preview and sound cues) is never
//! captured, nor listed as a playing app.

use super::{SourceQueue, Track};
use cinder_core::brand::APP_ID;
use pipewire as pw;
use pw::registry::GlobalObject;
use pw::spa;
use pw::spa::pod::Pod;
use pw::types::ObjectType;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;


/// Foreign links destroyed per (capture, source) pair before giving up and
/// just keeping the capture blocked, so we never fight a session manager in
/// a loop.
const MAX_LINK_KILLS: u8 = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct AudioRouting {
    /// One track each, in order (already trimmed and lower-cased).
    pub app_tracks: Vec<String>,
    /// Their track titles, for the playing-apps list.
    pub app_titles: Vec<String>,
    /// Apps whose sound is never recorded on any track.
    pub blocked_apps: Vec<String>,
    pub mic_enabled: bool,
    /// The input's `node.name`; `None` follows the default input.
    pub mic_device: Option<String>,
}

impl AudioRouting {
    pub fn with_mic_device(mut self, dev: Option<String>) -> Self {
        self.mic_device = dev;
        self
    }

    /// The app track an app's sound goes to, by title (`None`: Game if it
    /// is a running game, else not recorded).
    pub fn destination(&self, app: AppIdent<'_>) -> Option<String> {
        match route_app(self, app) {
            Some(Track::App(i)) => self.app_titles.get(i as usize).cloned(),
            _ => None,
        }
    }
}

/// What identifies an application stream.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppIdent<'a> {
    pub binary: &'a str,
    pub name: &'a str,
    /// `application.id` (Flatpak id, desktop id) when set.
    pub id: &'a str,
}

fn matches(list: &[String], app: AppIdent<'_>) -> bool {
    let fields = [app.binary.to_ascii_lowercase(), app.name.to_ascii_lowercase(), app.id.to_ascii_lowercase()];
    list.iter().any(|m| {
        let m = m.trim().to_ascii_lowercase();
        !m.is_empty()
            && (fields.iter().any(|f| !f.is_empty() && f.contains(&m))
                // A Flatpak id picked from the app menu also matches the
                // program it runs ("com.spotify.Client" -> "spotify").
                || crate::games::audio_aliases(&m).iter().any(|a| fields[..2].contains(a)))
    })
}

/// Which track an application stream is captured for: its own app track,
/// or `Game` meaning "the Game track while it is part of a running game"
/// (the mixer decides that live). `None`: never captured (blocked).
pub fn route_app(r: &AudioRouting, app: AppIdent<'_>) -> Option<Track> {
    if matches(&r.blocked_apps, app) {
        return None;
    }
    if let Some(i) = r.app_tracks.iter().position(|m| matches(std::slice::from_ref(m), app)) {
        return Some(Track::App(i as u8));
    }
    // Anything else may be (part of) a game: the mixer keeps it only while
    // it is, so a game added later, even a browser game, is heard.
    Some(Track::Game)
}

/// What a capture node may be linked from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allow {
    /// Output monitors (the desktop capture).
    Monitors,
    /// This one node (a per-app capture).
    Node(u32),
    /// Inputs: microphones and other sources (the mic capture).
    Inputs,
}

impl Allow {
    /// Whether a link from `from` (its global id and `media.class`) is fine.
    pub fn permits(self, from: u32, class: &str) -> bool {
        match self {
            Allow::Monitors => class.starts_with("Audio/Sink"),
            Allow::Node(id) => from == id,
            Allow::Inputs => class.starts_with("Audio/Source") || class == "Audio/Duplex",
        }
    }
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

/// Properties every capture stream gets. `purpose` makes the stream's
/// identity unique (see "Own identity per capture" above).
fn base_props(label: &str, purpose: &str, description: &str) -> pw::properties::PropertiesBox {
    let app_id = format!("{APP_ID}.{purpose}");
    pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_NAME => description,
        *pw::keys::APP_NAME => cinder_core::brand::APP_DISPLAY_NAME,
        *pw::keys::APP_ID => app_id.as_str(),
        *pw::keys::NODE_NAME => label,
        *pw::keys::NODE_DESCRIPTION => description,
        *pw::keys::NODE_LATENCY => "480/48000",
        // Never restore a remembered target or volume onto this stream.
        "state.restore-target" => "false",
        "state.restore-props" => "false",
    }
}

/// Per-app captures by the app stream's global id: the stream, its queue
/// and its label.
type PerApp = Rc<RefCell<HashMap<u32, (Capture, SourceQueue, String)>>>;

/// A capture node of ours, by `node.name`, with what may feed it.
struct Owned {
    queue: SourceQueue,
    allow: Allow,
}

#[derive(Debug, Clone)]
struct LinkInfo {
    input: u32,
    output: u32,
    blocked: bool,
}

/// The watchdog's view of the graph.
#[derive(Default)]
struct Graph {
    /// Every node: global id -> (media.class, node.name, owning process).
    nodes: HashMap<u32, (String, String, Option<u32>)>,
    /// Our capture nodes by label.
    owned: HashMap<String, Owned>,
    links: HashMap<u32, LinkInfo>,
    kills: HashMap<(String, u32), u8>,
}

impl Graph {
    /// The capture behind a node id, if it is one of ours.
    fn ours(&self, node: u32) -> Option<(&String, &Owned)> {
        let (_, name, pid) = self.nodes.get(&node)?;
        // Our own process (another Cinder's nodes have the same names).
        if pid.is_some_and(|p| p != std::process::id()) {
            return None;
        }
        self.owned.get_key_value(name)
    }

    /// Check one link and block or release its capture. Returns the link id
    /// to destroy when it is foreign.
    fn evaluate(&mut self, link: u32) -> Option<u32> {
        let info = self.links.get(&link)?.clone();
        let (label, owned) = self.ours(info.input)?;
        let (label, queue, allow) = (label.clone(), owned.queue.clone(), owned.allow);
        let ok = self.nodes.get(&info.output).map(|(class, _, _)| allow.permits(info.output, class));
        // A source we have not seen yet counts as foreign until it is known.
        let foreign = ok != Some(true);
        if foreign == info.blocked {
            return None;
        }
        self.links.get_mut(&link).expect("present").blocked = foreign;
        if foreign {
            queue.block();
            let from = self.nodes.get(&info.output).map(|(c, n, _)| format!("{n} ({c})")).unwrap_or_else(|| format!("node {}", info.output));
            let kills = self.kills.entry((label.clone(), info.output)).or_insert(0);
            if ok.is_some() && *kills < MAX_LINK_KILLS {
                *kills += 1;
                tracing::warn!("{label} was linked to {from}, which does not belong on its track; muted it and removed the link");
                return Some(link);
            }
            if ok.is_some() {
                tracing::debug!("{label} still linked to {from}; kept muted");
            }
        } else {
            queue.unblock();
        }
        None
    }

    fn remove_link(&mut self, link: u32) {
        if let Some(info) = self.links.remove(&link)
            && info.blocked
            && let Some((_, owned)) = self.ours(info.input)
        {
            owned.queue.unblock();
        }
    }
}

/// The playback half of a loopback, filter chain or effects app (EasyEffects,
/// virtual-sink loopbacks): it replays sound that apps already sent to it,
/// so capturing it as well would put those apps on the track twice.
fn is_relay(props: &spa::utils::dict::DictRef) -> bool {
    let has = |k: &str| props.get(k).is_some_and(|v| !v.is_empty());
    let named = |k: &str| props.get(k).is_some_and(|v| v.to_ascii_lowercase().contains("easyeffects"));
    has("node.link-group") || named(*pw::keys::APP_ID) || named(*pw::keys::APP_NAME) || named(*pw::keys::APP_PROCESS_BINARY)
}

/// Cinder's own playback streams (editor preview, sound cues). They set no
/// process id, so they are known by name.
fn is_own_playback(props: &spa::utils::dict::DictRef) -> bool {
    props.get(*pw::keys::NODE_NAME).is_some_and(|n| n.starts_with("cinder-"))
}

/// What to call an app in the playing list.
fn display_name(app: AppIdent<'_>) -> String {
    let n = if app.name.trim().is_empty() { app.binary } else { app.name };
    let mut c = n.trim().chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_else(|| "Unknown app".into())
}

/// What a list entry should hold to match this app: the Flatpak / app id
/// when there is one, else the program, else the name.
fn matcher_of(app: AppIdent<'_>) -> String {
    let pick = if app.id.contains('.') { app.id } else if !app.binary.is_empty() { app.binary } else { app.name };
    pick.trim().to_ascii_lowercase()
}

fn prop_u32(props: &spa::utils::dict::DictRef, key: &str) -> Option<u32> {
    props.get(key).and_then(|v| v.trim().parse().ok())
}

fn main(routing: AudioRouting, controls: Arc<super::MixerControls>, stop: Arc<AtomicBool>) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let graph: Rc<RefCell<Graph>> = Rc::new(RefCell::new(Graph::default()));
    let mut fixed: Vec<Capture> = Vec::new();
    let mine: RefCell<Vec<SourceQueue>> = RefCell::new(Vec::new());
    let new_queue = |t: Track, label: &str, allow: Allow| {
        let q = SourceQueue::new(t);
        controls.add(q.clone());
        mine.borrow_mut().push(q.clone());
        graph.borrow_mut().owned.insert(label.to_owned(), Owned { queue: q.clone(), allow });
        q
    };

    if routing.mic_enabled {
        let label = "cinder-mic";
        let mut props = base_props(label, "mic", "Cinder microphone");
        if let Some(dev) = routing.mic_device.as_deref().filter(|d| !d.is_empty()) {
            // If the chosen input is unplugged, the default input stands in
            // (still on the Mic track only) until it comes back.
            props.insert(*pw::keys::TARGET_OBJECT, dev);
        }
        fixed.push(open_capture(&core, label, props, new_queue(Track::Mic, label, Allow::Inputs))?);
    }

    // Per-application captures, keyed by the app stream's global id, with
    // the queue and label each one uses (unregistered when the app goes away).
    let per_app: PerApp = Rc::new(RefCell::new(HashMap::new()));
    let doomed: Rc<RefCell<Vec<u32>>> = Rc::new(RefCell::new(Vec::new()));
    let per_app_add = per_app.clone();
    let per_app_rm = per_app.clone();
    let core_for_reg = core.clone();
    let controls_for_reg = controls.clone();
    let controls_rm = controls.clone();
    let routing_for_reg = routing.clone();
    let graph_add = graph.clone();
    let graph_rm = graph.clone();
    let doomed_add = doomed.clone();
    let own_pid = std::process::id();
    let _reg_listener = registry
        .add_listener_local()
        .global(move |g: &GlobalObject<&spa::utils::dict::DictRef>| {
            let Some(props) = g.props else { return };
            match g.type_ {
                ObjectType::Node => {
                    let class = props.get(*pw::keys::MEDIA_CLASS).unwrap_or("").to_owned();
                    let name = props.get(*pw::keys::NODE_NAME).unwrap_or("").to_owned();
                    let pid = prop_u32(props, *pw::keys::APP_PROCESS_ID);
                    {
                        let mut gr = graph_add.borrow_mut();
                        gr.nodes.insert(g.id, (class.clone(), name, pid));
                        // Links seen before this node can be judged now.
                        let pending: Vec<u32> = gr.links.iter().filter(|(_, l)| l.output == g.id || l.input == g.id).map(|(id, _)| *id).collect();
                        for l in pending {
                            if let Some(kill) = gr.evaluate(l) {
                                doomed_add.borrow_mut().push(kill);
                            }
                        }
                    }
                    if class != "Stream/Output/Audio" || pid == Some(own_pid) || is_own_playback(props) {
                        return; // not an app's output, or our own preview / sound cue
                    }
                    if is_relay(props) {
                        return; // replays audio that is captured at its source
                    }
                    let app = AppIdent {
                        binary: props.get(*pw::keys::APP_PROCESS_BINARY).unwrap_or(""),
                        name: props.get(*pw::keys::APP_NAME).unwrap_or(""),
                        id: props.get(*pw::keys::APP_ID).unwrap_or(""),
                    };
                    let pid_of_app = prop_u32(props, *pw::keys::APP_PROCESS_ID);
                    let route = route_app(&routing_for_reg, app);
                    controls_for_reg.app_playing(crate::protocol::PlayingApp {
                        node: g.id,
                        name: display_name(app),
                        matcher: matcher_of(app),
                        track: routing_for_reg.destination(app),
                        game: None,
                        blocked: matches(&routing_for_reg.blocked_apps, app),
                        pid: pid_of_app,
                        binary: app.binary.to_owned(),
                        app_id: app.id.to_owned(),
                    });
                    let Some(track) = route else { return };
                    let Some(serial) = props.get(*pw::keys::OBJECT_SERIAL) else { return };
                    let label = format!("cinder-{}-{}", track.key(), g.id);
                    let description = format!("Cinder {} audio: {}", track.key(), if app.name.is_empty() { app.binary } else { app.name });
                    let mut p = base_props(&label, "app", &description);
                    p.insert(*pw::keys::TARGET_OBJECT, serial);
                    // Only ever this app: if it goes away, the capture ends
                    // instead of being moved to (say) the microphone.
                    p.insert("node.dont-fallback", "true");
                    p.insert(*pw::keys::NODE_DONT_RECONNECT, "true");
                    p.insert("node.dont-move", "true");
                    let key = super::AppKey {
                        pid: pid_of_app,
                        binary: app.binary.to_ascii_lowercase(),
                        name: app.name.to_ascii_lowercase(),
                        id: app.id.to_ascii_lowercase(),
                    };
                    let q = SourceQueue::for_app(track, key);
                    graph_add.borrow_mut().owned.insert(label.clone(), Owned { queue: q.clone(), allow: Allow::Node(g.id) });
                    match open_capture(&core_for_reg, &label, p, q.clone()) {
                        Ok(c) => {
                            tracing::info!("capturing {} ({}) into {}", app.binary, app.name, track.key());
                            controls_for_reg.add(q.clone());
                            per_app_add.borrow_mut().insert(g.id, (c, q, label));
                        }
                        Err(e) => {
                            graph_add.borrow_mut().owned.remove(&label);
                            tracing::warn!("could not capture {}: {e}", app.binary);
                        }
                    }
                }
                ObjectType::Link => {
                    let (Some(input), Some(output)) = (prop_u32(props, *pw::keys::LINK_INPUT_NODE), prop_u32(props, *pw::keys::LINK_OUTPUT_NODE)) else { return };
                    let mut gr = graph_add.borrow_mut();
                    gr.links.insert(g.id, LinkInfo { input, output, blocked: false });
                    if let Some(kill) = gr.evaluate(g.id) {
                        doomed_add.borrow_mut().push(kill);
                    }
                }
                _ => {}
            }
        })
        .global_remove(move |id| {
            controls_rm.app_stopped(id);
            if let Some((_, q, label)) = per_app_rm.borrow_mut().remove(&id) {
                controls_rm.remove(&q);
                graph_rm.borrow_mut().owned.remove(&label);
            }
            let mut gr = graph_rm.borrow_mut();
            gr.remove_link(id);
            gr.nodes.remove(&id);
        })
        .register();

    let ml = mainloop.clone();
    let reg_for_timer = registry.clone();
    let doomed_timer = doomed.clone();
    let warned = Cell::new(false);
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop.load(Ordering::Relaxed) {
            ml.quit();
            return;
        }
        // Foreign links are removed from here, outside the registry
        // callback that found them.
        for link in doomed_timer.borrow_mut().drain(..) {
            if reg_for_timer.destroy_global(link).into_result().is_err() && !warned.replace(true) {
                tracing::info!("not allowed to remove foreign audio links; they stay muted instead");
            }
        }
    });
    timer.update_timer(Some(Duration::from_millis(50)), Some(Duration::from_millis(50))).into_result()?;
    mainloop.run();
    drop(fixed);
    // This capture side is gone; its queues must not feed the mixer. Only
    // our own are removed, so a replacement capture that already started
    // keeps its queues.
    for (_, (_, q, _)) in per_app.borrow_mut().drain() {
        controls.remove(&q);
    }
    for q in mine.borrow().iter() {
        controls.remove(q);
    }
    Ok(())
}

/// An audio input the microphone can record from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDevice {
    /// `node.name`, what the config stores.
    pub name: String,
    /// What to show.
    pub description: String,
    /// The system's current default input.
    pub is_default: bool,
}

impl std::fmt::Display for InputDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.description)
    }
}

/// The name inside a `default.audio.source` metadata value (`{"name":"…"}`).
fn metadata_name(value: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(value).ok()?.get("name")?.as_str().map(str::to_owned)
}

/// Every audio input (microphones, line-ins, virtual sources), default
/// first. Output monitors are left out: they are not microphones.
pub fn list_inputs() -> Result<Vec<InputDevice>, String> {
    let err = |e: pw::Error| format!("PipeWire: {e}");
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(err)?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(err)?;
    let core = context.connect_rc(None).map_err(err)?;
    let registry = core.get_registry_rc().map_err(err)?;

    let found: Rc<RefCell<Vec<InputDevice>>> = Rc::new(RefCell::new(Vec::new()));
    let default: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let metadata: Rc<RefCell<Vec<(pw::metadata::Metadata, pw::metadata::MetadataListener)>>> = Rc::new(RefCell::new(Vec::new()));
    let (found_g, default_g, meta_g, reg) = (found.clone(), default.clone(), metadata.clone(), registry.clone());
    let _listener = registry
        .add_listener_local()
        .global(move |g: &GlobalObject<&spa::utils::dict::DictRef>| {
            let Some(props) = g.props else { return };
            match g.type_ {
                ObjectType::Node => {
                    let class = props.get(*pw::keys::MEDIA_CLASS).unwrap_or("");
                    if !(class.starts_with("Audio/Source") || class == "Audio/Duplex") {
                        return;
                    }
                    let Some(name) = props.get(*pw::keys::NODE_NAME) else { return };
                    let description = props.get(*pw::keys::NODE_DESCRIPTION).or(props.get(*pw::keys::NODE_NICK)).unwrap_or(name).to_owned();
                    found_g.borrow_mut().push(InputDevice { name: name.to_owned(), description, is_default: false });
                }
                ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                    let Ok(md) = reg.bind::<pw::metadata::Metadata, _>(g) else { return };
                    let d = default_g.clone();
                    let l = md
                        .add_listener_local()
                        .property(move |_, key, _, value| {
                            if key == Some("default.audio.source") {
                                *d.borrow_mut() = value.and_then(metadata_name);
                            }
                            0
                        })
                        .register();
                    meta_g.borrow_mut().push((md, l));
                }
                _ => {}
            }
        })
        .register();

    // Two round trips: the first lists the globals, the second delivers the
    // properties of the metadata bound during the first.
    for _ in 0..2 {
        let done = Rc::new(Cell::new(false));
        let pending = core.sync(0).map_err(err)?;
        let (d, ml) = (done.clone(), mainloop.clone());
        let _core_listener = core
            .add_listener_local()
            .done(move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending {
                    d.set(true);
                    ml.quit();
                }
            })
            .register();
        let ml = mainloop.clone();
        let timeout = mainloop.loop_().add_timer(move |_| ml.quit());
        timeout.update_timer(Some(Duration::from_secs(2)), None).into_result().map_err(|e| format!("PipeWire: {e}"))?;
        mainloop.run();
        if !done.get() {
            return Err("PipeWire did not answer in time".into());
        }
    }
    let default = default.borrow().clone();
    let mut list = found.borrow().clone();
    for d in list.iter_mut() {
        d.is_default = Some(&d.name) == default.as_ref();
    }
    list.sort_by_key(|d| (!d.is_default, d.description.to_ascii_lowercase()));
    list.dedup_by(|a, b| a.name == b.name);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routing() -> AudioRouting {
        AudioRouting {
            app_tracks: vec!["discord".into(), "spotify".into()],
            app_titles: vec!["Discord".into(), "Spotify".into()],
            blocked_apps: Vec::new(),
            mic_enabled: false,
            mic_device: None,
        }
    }

    fn app<'a>(binary: &'a str, name: &'a str) -> AppIdent<'a> {
        AppIdent { binary, name, id: "" }
    }



    #[test]
    fn listed_apps_get_their_track_and_the_rest_may_be_games() {
        let r = routing();
        assert_eq!(route_app(&r, app("Discord", "")), Some(Track::App(0)));
        assert_eq!(route_app(&r, app("", "spotify")), Some(Track::App(1)));
        assert_eq!(route_app(&r, app("wine64-preloader", "Elden Ring")), Some(Track::Game), "a candidate: on Game only while a game");
        assert_eq!(r.destination(app("spotify", "")).as_deref(), Some("Spotify"));
        assert_eq!(r.destination(app("firefox", "")), None);
    }

    #[test]
    fn flatpak_ids_match_their_program() {
        let mut r = routing();
        r.app_tracks = vec!["com.spotify.client".into()];
        r.app_titles = vec!["Spotify".into()];
        assert_eq!(route_app(&r, app("spotify", "Spotify")), Some(Track::App(0)));
        assert_eq!(route_app(&r, app("client", "")), Some(Track::Game), "generic parts never match");
        assert!(crate::games::audio_aliases("org.gnome.Music").contains(&"music".to_string()));
        assert!(crate::games::audio_aliases("discord").is_empty());
    }

    #[test]
    fn matcher_prefers_app_ids_then_programs() {
        assert_eq!(matcher_of(AppIdent { binary: "spotify", name: "Spotify", id: "com.spotify.Client" }), "com.spotify.client");
        assert_eq!(matcher_of(AppIdent { binary: "Discord", name: "WEBRTC VoiceEngine", id: "" }), "discord");
        assert_eq!(display_name(AppIdent { binary: "mpv", name: "", id: "" }), "Mpv");
    }



    #[test]
    fn blocked_apps_are_never_captured() {
        let mut r = routing();
        r.blocked_apps = vec!["signal".into()];
        assert_eq!(route_app(&r, AppIdent { binary: "", name: "", id: "org.signal.Signal" }), None);
        r.app_tracks.push("signal".into());
        assert_eq!(route_app(&r, app("signal-desktop", "")), None, "muting wins over an app track");
    }



    #[test]
    fn link_rules_keep_the_mic_on_its_track() {
        assert!(Allow::Monitors.permits(40, "Audio/Sink"));
        assert!(!Allow::Monitors.permits(41, "Audio/Source"), "the desktop capture may never hear a mic");
        assert!(!Allow::Monitors.permits(41, "Audio/Source/Virtual"));
        assert!(Allow::Node(7).permits(7, "Stream/Output/Audio"));
        assert!(!Allow::Node(7).permits(41, "Audio/Source"), "a per-app capture hears its app only");
        assert!(Allow::Inputs.permits(41, "Audio/Source"));
        assert!(Allow::Inputs.permits(41, "Audio/Duplex"));
        assert!(!Allow::Inputs.permits(40, "Audio/Sink"), "the mic capture never hears the desktop");
    }

    #[test]
    fn watchdog_blocks_foreign_links_and_releases_them() {
        let me = std::process::id();
        let mut g = Graph::default();
        let q = SourceQueue::new(Track::Game);
        g.owned.insert("cinder-desktop".into(), Owned { queue: q.clone(), allow: Allow::Monitors });
        g.nodes.insert(10, ("Stream/Input/Audio".into(), "cinder-desktop".into(), Some(me)));
        g.nodes.insert(20, ("Audio/Sink".into(), "speakers".into(), None));
        g.nodes.insert(30, ("Audio/Source".into(), "usb-mic".into(), None));

        g.links.insert(1, LinkInfo { input: 10, output: 20, blocked: false });
        assert_eq!(g.evaluate(1), None);
        assert!(!q.is_blocked());

        g.links.insert(2, LinkInfo { input: 10, output: 30, blocked: false });
        assert_eq!(g.evaluate(2), Some(2), "the mic link is removed");
        assert!(q.is_blocked());
        q.push(&[1.0, 1.0]);
        assert!(q.buf.lock().unwrap().is_empty(), "nothing from a mixed-in mic is kept");

        g.remove_link(2);
        assert!(!q.is_blocked());
    }

    #[test]
    fn watchdog_ignores_other_processes() {
        let mut g = Graph::default();
        let q = SourceQueue::new(Track::Game);
        g.owned.insert("cinder-desktop".into(), Owned { queue: q.clone(), allow: Allow::Monitors });
        // Another Cinder instance's node with the same name.
        g.nodes.insert(10, ("Stream/Input/Audio".into(), "cinder-desktop".into(), Some(u32::MAX)));
        g.nodes.insert(30, ("Audio/Source".into(), "usb-mic".into(), None));
        g.links.insert(2, LinkInfo { input: 10, output: 30, blocked: false });
        assert_eq!(g.evaluate(2), None);
        assert!(!q.is_blocked());
    }

    #[test]
    fn relays_are_not_captured_twice() {
        let props = |pairs: &[(&str, &str)]| {
            let mut p = pw::properties::PropertiesBox::new();
            for (k, v) in pairs {
                p.insert(*k, *v);
            }
            p
        };
        assert!(is_relay(props(&[("node.link-group", "loopback-123-4")]).as_ref()));
        assert!(is_relay(props(&[("application.id", "com.github.wwmm.easyeffects")]).as_ref()));
        assert!(!is_relay(props(&[("application.process.binary", "cs2")]).as_ref()));
    }

    #[test]
    fn parses_default_metadata() {
        assert_eq!(metadata_name(r#"{ "name": "alsa_input.usb-Mic" }"#), Some("alsa_input.usb-Mic".into()));
        assert_eq!(metadata_name("garbage"), None);
    }
}

#[cfg(test)]
mod latency_probe {
    use super::*;

    /// Run by hand: `cargo test -p cinder-engine mic_queue_probe -- --ignored --nocapture`.
    /// Captures the default mic for a few seconds, draining it like the
    /// mixer does (10 ms a tick), and prints how much stays queued: that is
    /// how late the meter and the track are.
    #[test]
    #[ignore]
    fn mic_queue_probe() {
        let controls = crate::audio::MixerControls::new(false, 0.0);
        let stop = Arc::new(AtomicBool::new(false));
        let routing = AudioRouting { app_tracks: vec![], app_titles: vec![], blocked_apps: vec![], mic_enabled: true, mic_device: None };
        run(routing, controls.clone(), stop.clone());
        let start = std::time::Instant::now();
        let mut out = vec![0f32; 960];
        let mut tick = 0u64;
        let mut worst = 0usize;
        while start.elapsed() < std::time::Duration::from_secs(6) {
            let due = start + std::time::Duration::from_millis(tick * 10);
            std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
            let mut lens = Vec::new();
            for q in controls.sources.lock().unwrap().iter() {
                out.iter_mut().for_each(|s| *s = 0.0);
                q.take_into(&mut out);
                lens.push(q.buf.lock().unwrap().len());
            }
            worst = worst.max(lens.iter().copied().max().unwrap_or(0));
            if tick.is_multiple_of(50) {
                println!("t={:.1}s queued after take (ms): {:?}", start.elapsed().as_secs_f32(), lens.iter().map(|l| *l as f32 / 96.0).collect::<Vec<_>>());
            }
            tick += 1;
        }
        println!("worst {:.1} ms", worst as f32 / 96.0);
        stop.store(true, Ordering::Relaxed);
    }
}

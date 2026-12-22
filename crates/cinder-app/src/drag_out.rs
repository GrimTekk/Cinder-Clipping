//! Dragging a file out of Cinder's window and into another app, on Wayland.
//!
//! The windowing library can only take drops, not start them, so this asks
//! the desktop itself, over the window's own connection: a drag has to come
//! from the client whose window was pressed, and quote that press's serial.
//!
//! The connection is shared and stays open for as long as Cinder runs. No
//! thread waits on it but during a drag: what arrives in between is handled
//! by [`keep_up`].

use std::io::Write;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{delegate_noop, event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};

const URI_LIST: &str = "text/uri-list";

/// A picture to carry along: width, height, RGBA.
pub type Picture = (u32, u32, Vec<u8>);

#[derive(Default)]
struct State {
    has_pointer: bool,
    /// The last press of the left button.
    press: Option<u32>,
    carrying: Option<PathBuf>,
    /// The picture beside the pointer.
    icon: Option<(wl_surface::WlSurface, wl_buffer::WlBuffer)>,
}

impl State {
    fn over(&mut self) {
        self.carrying = None;
        if let Some((surface, buffer)) = self.icon.take() {
            surface.destroy();
            buffer.destroy();
        }
    }
}

struct Desk {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    compositor: wl_compositor::WlCompositor,
    manager: wl_data_device_manager::WlDataDeviceManager,
    device: wl_data_device::WlDataDevice,
    seat: wl_seat::WlSeat,
    shm: wl_shm::WlShm,
    pointer: Option<wl_pointer::WlPointer>,
}

/// Never let go: what the desktop sends to something no longer listening
/// would end the program. A failure is kept too, and not tried again.
static DESK: Mutex<Option<Option<Desk>>> = Mutex::new(None);

/// Whether the pointer is to be followed, for when a drag ends.
static WANTED: AtomicBool = AtomicBool::new(false);

/// The left mouse button, in the kernel's numbers.
const BTN_LEFT: u32 = 0x110;

/// Get ready for a drag, before the press that starts it. `display` is the
/// window's `wl_display`. Whether files can be dragged out here.
///
/// # Safety
/// `display` must be the live connection of Cinder's windows, which stays
/// open until the program ends.
pub unsafe fn listen(display: *mut std::ffi::c_void) -> bool {
    WANTED.store(true, Ordering::Relaxed);
    let mut desk = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let desk = desk.get_or_insert_with(|| {
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        Desk::open(Connection::from_backend(backend)).inspect_err(|e| tracing::info!("no dragging files out: {e}")).ok()
    });
    let Some(d) = desk.as_mut() else { return false };
    d.listen()
}

/// Stop following the pointer, until the next [`listen`].
pub fn rest() {
    WANTED.store(false, Ordering::Relaxed);
    if let Ok(mut desk) = DESK.try_lock()
        && let Some(Some(d)) = desk.as_mut()
    {
        d.rest();
    }
}

/// Go through what has arrived, so it doesn't pile up while listening.
pub fn keep_up() {
    if let Ok(mut desk) = DESK.try_lock()
        && let Some(Some(d)) = desk.as_mut()
    {
        let _ = d.queue.dispatch_pending(&mut d.state);
    }
}

/// Start dragging `path` from the window whose `wl_surface` this is, with
/// the button held down on it. The other app gets a copy.
///
/// # Safety
/// `surface` must be a live surface of the connection given to [`listen`].
pub unsafe fn start(surface: *mut std::ffi::c_void, path: &Path, picture: Option<Picture>) -> bool {
    // (Taken while another drag goes on.)
    let Ok(mut desk) = DESK.try_lock() else { return false };
    let Some(Some(d)) = desk.as_mut() else { return false };
    let Ok(id) = (unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.cast()) }) else { return false };
    let Ok(surface) = wl_surface::WlSurface::from_id(&d.conn, id) else { return false };
    if !d.start(&surface, path, picture) {
        return false;
    }
    drop(desk);
    // The other app asks for the file while it is held over it.
    std::thread::Builder::new()
        .name("cinder-drag".into())
        .spawn(|| {
            let mut desk = DESK.lock().unwrap_or_else(|e| e.into_inner());
            let Some(Some(d)) = desk.as_mut() else { return };
            while d.state.carrying.is_some() {
                if d.queue.blocking_dispatch(&mut d.state).is_err() {
                    d.state.over();
                }
            }
            let _ = d.conn.flush();
            // The popup was closed meanwhile.
            if !WANTED.load(Ordering::Relaxed) {
                d.rest();
            }
        })
        .is_ok()
}

impl Desk {
    fn open(conn: Connection) -> Result<Self, String> {
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let bind = |e: wayland_client::globals::BindError| e.to_string();
        let compositor = globals.bind(&qh, 1..=4, ()).map_err(bind)?;
        // From version 3 on, both sides say it is a copy and when it is over.
        let manager: wl_data_device_manager::WlDataDeviceManager = globals.bind(&qh, 3..=3, ()).map_err(bind)?;
        let seat: wl_seat::WlSeat = globals.bind(&qh, 3..=5, ()).map_err(bind)?;
        let shm = globals.bind(&qh, 1..=1, ()).map_err(bind)?;
        let device = manager.get_data_device(&seat, &qh, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        Ok(Self { conn, queue, state, compositor, manager, device, seat, shm, pointer: None })
    }

    fn listen(&mut self) -> bool {
        let _ = self.queue.dispatch_pending(&mut self.state);
        if self.pointer.is_none() && self.state.has_pointer {
            self.pointer = Some(self.seat.get_pointer(&self.queue.handle(), ()));
            let _ = self.conn.flush();
        }
        self.pointer.is_some()
    }

    fn rest(&mut self) {
        let _ = self.queue.dispatch_pending(&mut self.state);
        if let Some(p) = self.pointer.take() {
            p.release();
            let _ = self.conn.flush();
        }
        self.state.press = None;
    }

    fn start(&mut self, surface: &wl_surface::WlSurface, path: &Path, picture: Option<Picture>) -> bool {
        let _ = self.queue.dispatch_pending(&mut self.state);
        let Some(serial) = self.state.press.take() else { return false };
        let qh = self.queue.handle();
        let source = self.manager.create_data_source(&qh, ());
        source.offer(URI_LIST.into());
        source.set_actions(wl_data_device_manager::DndAction::Copy);
        let icon = picture.and_then(|p| self.picture(p));
        self.device.start_drag(Some(&source), surface, icon.as_ref().map(|(s, _)| s), serial);
        if let Some((s, buffer)) = &icon {
            // Beside the pointer, not under it.
            s.attach(Some(buffer), 12, 12);
            s.damage(0, 0, i32::MAX, i32::MAX);
            s.commit();
        }
        self.state.over();
        self.state.icon = icon;
        self.state.carrying = Some(path.to_path_buf());
        self.conn.flush().is_ok()
    }

    /// A surface showing the picture (which it shows once committed).
    fn picture(&self, (w, h, rgba): Picture) -> Option<(wl_surface::WlSurface, wl_buffer::WlBuffer)> {
        let size = w as usize * h as usize * 4;
        if size == 0 || rgba.len() != size {
            return None;
        }
        // Its pixels are blue, green, red, alpha.
        let bgra: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|&[r, g, b, a]| [b, g, r, a]).collect();
        let fd = unsafe { libc::memfd_create(c"cinder-drag".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let mut file = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd) };
        file.write_all(&bgra).ok()?;
        let qh = self.queue.handle();
        let pool = self.shm.create_pool(file.as_fd(), size as i32, &qh, ());
        let buffer = pool.create_buffer(0, w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888, &qh, ());
        pool.destroy();
        Some((self.compositor.create_surface(&qh, ()), buffer))
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(st: &mut Self, _: &wl_seat::WlSeat, e: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e {
            st.has_pointer = c.contains(wl_seat::Capability::Pointer);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(st: &mut Self, _: &wl_pointer::WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button { serial, button: BTN_LEFT, state, .. } = e {
            st.press = matches!(state, WEnum::Value(wl_pointer::ButtonState::Pressed)).then_some(serial);
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for State {
    fn event(st: &mut Self, source: &wl_data_source::WlDataSource, e: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_data_source::Event::Send { mime_type, fd } if mime_type == URI_LIST => {
                if let Some(p) = &st.carrying {
                    let _ = std::fs::File::from(fd).write_all(format!("{}\r\n", crate::library::file_uri(p)).as_bytes());
                }
            }
            // Dropped somewhere that took it, or nowhere.
            wl_data_source::Event::DndFinished | wl_data_source::Event::Cancelled => {
                source.destroy();
                st.over();
            }
            _ => {}
        }
    }
}

// What others offer Cinder is the windowing library's business.
impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
    fn event(_: &mut Self, _: &wl_data_device::WlDataDevice, e: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_data_device::Event::Selection { id: Some(offer) } | wl_data_device::Event::Enter { id: Some(offer), .. } => offer.destroy(),
            _ => {}
        }
    }

    event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

delegate_noop!(State: ignore wl_data_offer::WlDataOffer);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: wl_compositor::WlCompositor);
delegate_noop!(State: wl_shm_pool::WlShmPool);
delegate_noop!(State: wl_data_device_manager::WlDataDeviceManager);

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, Instant};
    use wayland_server::protocol as sp;
    use wayland_server::{Client, DataInit, Display, DisplayHandle, GlobalDispatch, New, Resource};

    /// A desktop with a mouse, that takes what is dragged at once.
    #[derive(Default)]
    struct Desktop {
        pointers: Vec<sp::wl_pointer::WlPointer>,
        offered: Vec<String>,
        icon: Option<sp::wl_surface::WlSurface>,
        shown: Vec<sp::wl_surface::WlSurface>,
        drag: Option<(u32, String, bool)>,
        from: Option<sp::wl_surface::WlSurface>,
    }

    macro_rules! global {
        ($t:ty, $then:expr) => {
            impl GlobalDispatch<$t, ()> for Desktop {
                fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, new: New<$t>, _: &(), init: &mut DataInit<'_, Self>) {
                    let made = init.init(new, ());
                    let then: fn($t) = $then;
                    then(made);
                }
            }
        };
    }
    macro_rules! requests {
        ($t:ty, $req:ty, |$st:ident, $r:ident, $q:ident, $init:ident| $body:expr) => {
            impl wayland_server::Dispatch<$t, ()> for Desktop {
                fn request($st: &mut Self, _: &Client, $r: &$t, $q: $req, _: &(), _: &DisplayHandle, $init: &mut DataInit<'_, Self>) {
                    $body
                }
            }
        };
    }
    global!(sp::wl_compositor::WlCompositor, drop);
    global!(sp::wl_shm::WlShm, drop);
    global!(sp::wl_data_device_manager::WlDataDeviceManager, drop);
    global!(sp::wl_seat::WlSeat, |r| r.capabilities(sp::wl_seat::Capability::Pointer));
    requests!(sp::wl_compositor::WlCompositor, sp::wl_compositor::Request, |_st, _r, q, init| if let sp::wl_compositor::Request::CreateSurface { id } = q {
        init.init(id, ());
    });
    requests!(sp::wl_surface::WlSurface, sp::wl_surface::Request, |st, r, q, _init| if let sp::wl_surface::Request::Commit = q {
        st.shown.push(r.clone());
    });
    requests!(sp::wl_shm::WlShm, sp::wl_shm::Request, |_st, _r, q, init| if let sp::wl_shm::Request::CreatePool { id, .. } = q {
        init.init(id, ());
    });
    requests!(sp::wl_shm_pool::WlShmPool, sp::wl_shm_pool::Request, |_st, _r, q, init| if let sp::wl_shm_pool::Request::CreateBuffer { id, .. } = q {
        init.init(id, ());
    });
    requests!(sp::wl_buffer::WlBuffer, sp::wl_buffer::Request, |_st, _r, _q, _init| ());
    requests!(sp::wl_pointer::WlPointer, sp::wl_pointer::Request, |_st, _r, _q, _init| ());
    requests!(sp::wl_seat::WlSeat, sp::wl_seat::Request, |st, _r, q, init| if let sp::wl_seat::Request::GetPointer { id } = q {
        st.pointers.push(init.init(id, ()));
    });
    requests!(sp::wl_data_device_manager::WlDataDeviceManager, sp::wl_data_device_manager::Request, |_st, _r, q, init| match q {
        sp::wl_data_device_manager::Request::CreateDataSource { id } => _ = init.init(id, ()),
        sp::wl_data_device_manager::Request::GetDataDevice { id, .. } => _ = init.init(id, ()),
        _ => {}
    });
    requests!(sp::wl_data_source::WlDataSource, sp::wl_data_source::Request, |st, _r, q, _init| if let sp::wl_data_source::Request::Offer { mime_type } = q {
        st.offered.push(mime_type);
    });
    requests!(sp::wl_data_device::WlDataDevice, sp::wl_data_device::Request, |st, _r, q, _init| if let sp::wl_data_device::Request::StartDrag { source: Some(source), origin, icon, serial } = q {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        source.send(URI_LIST.into(), theirs.as_fd());
        drop(theirs);
        st.from = Some(origin);
        st.icon = icon;
        st.drag = Some((serial, String::new(), false));
        // (Read once the client has had a chance to answer.)
        source.dnd_finished();
        std::thread::spawn({
            let got = GOT.lock().unwrap().clone().unwrap();
            move || {
                let mut s = String::new();
                ours.read_to_string(&mut s).unwrap();
                got.send(s).unwrap();
            }
        });
    });

    static GOT: Mutex<Option<mpsc::Sender<String>>> = Mutex::new(None);

    struct App;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
        fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    delegate_noop!(App: wl_compositor::WlCompositor);
    delegate_noop!(App: ignore wl_surface::WlSurface);

    #[test]
    fn a_file_is_dragged_from_the_window_that_was_pressed() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (tx, got) = mpsc::channel();
        *GOT.lock().unwrap() = Some(tx);
        let desktop = Arc::new(Mutex::new(Desktop::default()));
        let (press, pressed) = mpsc::channel::<u32>();
        std::thread::spawn({
            let desktop = desktop.clone();
            move || {
                let mut display = Display::<Desktop>::new().unwrap();
                let mut h = display.handle();
                h.create_global::<Desktop, sp::wl_compositor::WlCompositor, _>(4, ());
                h.create_global::<Desktop, sp::wl_shm::WlShm, _>(1, ());
                h.create_global::<Desktop, sp::wl_seat::WlSeat, _>(5, ());
                h.create_global::<Desktop, sp::wl_data_device_manager::WlDataDeviceManager, _>(3, ());
                h.insert_client(theirs, Arc::new(())).unwrap();
                loop {
                    let mut d = desktop.lock().unwrap();
                    display.dispatch_clients(&mut d).unwrap();
                    if let Ok(serial) = pressed.try_recv() {
                        for p in &d.pointers {
                            p.button(serial, 0, BTN_LEFT, sp::wl_pointer::ButtonState::Pressed);
                        }
                    }
                    drop(d);
                    display.flush_clients().unwrap();
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });

        // The window's own side, as the windowing library has it.
        let conn = Connection::from_socket(ours).unwrap();
        let (globals, mut queue) = registry_queue_init::<App>(&conn).unwrap();
        let compositor: wl_compositor::WlCompositor = globals.bind(&queue.handle(), 1..=4, ()).unwrap();
        let window = compositor.create_surface(&queue.handle(), ());
        queue.roundtrip(&mut App).unwrap();

        let file = Path::new("/clips/a clip.mp4");
        let picture = || Some((2, 2, vec![200; 16]));
        let surface: *mut std::ffi::c_void = window.id().as_ptr().cast();
        assert!(unsafe { listen(conn.backend().display_ptr().cast()) });
        assert!(!unsafe { start(surface, file, None) }, "nothing is pressed");

        queue.roundtrip(&mut App).unwrap();
        press.send(77).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        queue.roundtrip(&mut App).unwrap();
        assert!(unsafe { start(surface, file, picture()) });

        assert_eq!(got.recv_timeout(Duration::from_secs(5)).unwrap(), "file:///clips/a%20clip.mp4\r\n");
        {
            let d = desktop.lock().unwrap();
            assert_eq!(d.drag.as_ref().unwrap().0, 77, "with that press's serial");
            assert_eq!(d.offered, [URI_LIST]);
            assert_eq!(d.from.as_ref().unwrap().id().protocol_id(), window.id().protocol_id());
            let icon = d.icon.as_ref().expect("a picture");
            assert!(d.shown.contains(icon), "that is shown");
        }
        // Over with: ready for the next one, and quiet when put to rest.
        let until = Instant::now() + Duration::from_secs(5);
        while DESK.try_lock().map_or(true, |d| d.as_ref().unwrap().as_ref().unwrap().state.carrying.is_some()) {
            assert!(Instant::now() < until, "the drag ends");
            std::thread::sleep(Duration::from_millis(5));
        }
        rest();
        assert!(!unsafe { start(surface, file, None) });
        // The connection must outlive what listens on it.
        std::mem::forget((conn, queue));
    }

    /// That the desktop in use has all this needs. Nothing is shown.
    #[test]
    #[ignore = "asks the desktop it runs on"]
    fn this_desktop_can_do_it() {
        let conn = Connection::connect_to_env().expect("a Wayland desktop");
        assert!(unsafe { listen(conn.backend().display_ptr().cast()) });
        keep_up();
        rest();
        std::mem::forget(conn);
    }
}

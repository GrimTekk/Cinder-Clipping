//! Whole screens of the app drawn to PNG files without a window, to look at
//! after changing the UI. Ignored by default; needs folders of its own so
//! your settings and Library are left alone:
//!
//! ```sh
//! D=$(mktemp -d); env HOME=$D XDG_CONFIG_HOME=$D/c XDG_DATA_HOME=$D/d XDG_CACHE_HOME=$D/k \
//!   CINDER_QA_CLIP=clip.mkv CINDER_QA_OUT=$D cargo test -p cinder-app qa_screens -- --ignored
//! ```

use crate::app::{Cinder, Message};
use iced::advanced::renderer::{Headless, Style};
use iced::advanced::{clipboard, mouse};
use iced::futures::StreamExt;
use iced::{Event, Pixels, Point, Size, Task};
use iced_runtime::user_interface::{Cache, UserInterface};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub struct Stage {
    pub app: Cinder,
    rt: tokio::runtime::Runtime,
    renderer: iced::Renderer,
    cache: Option<Cache>,
    size: Size,
    /// Pixels per point in the pictures.
    scale: f32,
    out: PathBuf,
}

impl Stage {
    pub fn new(size: Size) -> Self {
        let out = PathBuf::from(std::env::var_os("CINDER_QA_OUT").expect("CINDER_QA_OUT: a folder for the pictures"));
        assert!(cinder_core::Config::config_dir().starts_with(&out), "give it settings of its own, as described above");
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        for f in crate::style::FONT_FILES {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(f.into());
        }
        let renderer = rt.block_on(<iced::Renderer as Headless>::new(crate::style::SANS, Pixels(16.0), None)).expect("a renderer");
        let (mut app, boot) = Cinder::boot();
        app.window = Some(iced::window::Id::unique());
        app.booting = None;
        (app.window_width, app.window_height) = (size.width, size.height);
        let mut s = Self { app, rt, renderer, cache: Some(Cache::new()), size, scale: 1.0, out };
        s.run(boot);
        s
    }

    /// Handle a message and everything that follows from it.
    pub fn send(&mut self, m: Message) {
        let t = self.app.update(m);
        self.run(t);
    }

    fn run(&mut self, task: Task<Message>) {
        let Some(mut stream) = iced_runtime::task::into_stream(task) else { return };
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let next = self.rt.block_on(async { tokio::time::timeout(left, stream.next()).await });
            match next {
                Ok(Some(iced_runtime::Action::Output(m))) => self.send(m),
                Ok(Some(iced_runtime::Action::Widget(op))) => self.operate(op),
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return,
            }
        }
    }

    /// Focus, scroll and the like, as the window does them.
    fn operate(&mut self, op: Box<dyn iced::advanced::widget::Operation>) {
        use iced::advanced::widget::operation::Outcome;
        let mut ui = UserInterface::build(self.app.view(iced::window::Id::unique()), self.size, self.cache.take().unwrap(), &mut self.renderer);
        let mut next = Some(op);
        while let Some(mut op) = next.take() {
            ui.operate(&self.renderer, op.as_mut());
            if let Outcome::Chain(more) = op.finish() {
                next = Some(more);
            }
        }
        self.cache = Some(ui.into_cache());
    }

    /// Give the interface these events, with the cursor at `at`.
    pub fn input(&mut self, at: Point, events: &[Event]) {
        let mut messages = Vec::new();
        {
            let mut ui = UserInterface::build(self.app.view(iced::window::Id::unique()), self.size, self.cache.take().unwrap(), &mut self.renderer);
            let _ = ui.update(events, mouse::Cursor::Available(at), &mut self.renderer, &mut clipboard::Null, &mut messages);
            self.cache = Some(ui.into_cache());
        }
        for m in messages {
            self.send(m);
        }
    }

    pub fn event(&mut self, at: Point, e: mouse::Event) {
        self.input(at, &[Event::Mouse(e)]);
    }

    pub fn to(&mut self, at: Point) {
        self.event(at, mouse::Event::CursorMoved { position: at });
    }

    pub fn press(&mut self, at: Point) {
        self.to(at);
        self.event(at, mouse::Event::ButtonPressed(mouse::Button::Left));
    }

    pub fn release(&mut self, at: Point) {
        self.event(at, mouse::Event::ButtonReleased(mouse::Button::Left));
    }

    pub fn key(&mut self, k: &str, m: iced::keyboard::Modifiers) {
        self.send(Message::KeyPressed(iced::keyboard::Key::Character(k.into()), m));
    }

    pub fn key_named(&mut self, k: iced::keyboard::key::Named) {
        self.send(Message::KeyPressed(iced::keyboard::Key::Named(k), Default::default()));
    }

    pub fn click(&mut self, at: Point) {
        self.press(at);
        self.release(at);
    }

    /// Let every animation finish, then draw the window to `name`.png.
    pub fn shoot(&mut self, name: &str) {
        self.shoot_after(name, Duration::from_secs(3));
    }

    /// Draw the window as it is `after` from now, in the middle of whatever
    /// is coming or going. (Widgets that ease on their own are settled.)
    pub fn shoot_after(&mut self, name: &str, after: Duration) {
        self.frame(name, after, Duration::from_secs(3));
    }

    /// Draw it with everything caught in the act, `after` from now.
    pub fn shoot_moving(&mut self, name: &str, after: Duration) {
        self.frame("", Duration::ZERO, Duration::ZERO);
        std::thread::sleep(after);
        self.frame(name, Duration::ZERO, Duration::ZERO);
    }

    fn frame(&mut self, name: &str, after: Duration, settle: Duration) {
        self.app.now = Instant::now() + after;
        let theme = self.app.theme(iced::window::Id::unique());
        let at = mouse::Cursor::Available(Point::new(-1.0, -1.0));
        let mut ui = UserInterface::build(self.app.view(iced::window::Id::unique()), self.size, self.cache.take().unwrap(), &mut self.renderer);
        // One to start the animations, one after they end.
        let redraw = [Duration::ZERO, settle].map(|s| Event::Window(iced::window::Event::RedrawRequested(Instant::now() + s)));
        let mut asked = Vec::new();
        let _ = ui.update(&redraw, at, &mut self.renderer, &mut clipboard::Null, &mut asked);
        ui.draw(&mut self.renderer, &theme, &Style { text_color: self.app.skin.text }, at);
        self.cache = Some(ui.into_cache());
        if name.is_empty() {
            return;
        }
        let size = Size::new((self.size.width * self.scale) as u32, (self.size.height * self.scale) as u32);
        let px = self.renderer.screenshot(size, self.scale, self.app.skin.bg);
        image::RgbaImage::from_raw(size.width, size.height, px).unwrap().save(self.out.join(format!("{name}.png"))).unwrap();
        // Pictures that came on screen ask for sharp stills.
        for m in asked.into_iter().filter(|m| matches!(m, Message::Pic(_))) {
            self.send(m);
        }
    }
}

impl Stage {
    /// Only the texts of the Editor's viewer, over black.
    fn titles(&mut self, size: Size) -> image::RgbaImage {
        let layer = crate::titles::layer(self.app.skin, &self.app.editor).expect("texts");
        let theme = self.app.theme(iced::window::Id::unique());
        let mut ui = UserInterface::build(layer, size, Cache::new(), &mut self.renderer);
        ui.draw(&mut self.renderer, &theme, &Style { text_color: iced::Color::WHITE }, mouse::Cursor::Unavailable);
        let size = Size::new(size.width as u32, size.height as u32);
        image::RgbaImage::from_raw(size.width, size.height, self.renderer.screenshot(size, 1.0, iced::Color::BLACK)).unwrap()
    }
}

fn library_with_clip() -> PathBuf {
    let src = PathBuf::from(std::env::var_os("CINDER_QA_CLIP").expect("CINDER_QA_CLIP"));
    let dir = cinder_core::Config::default().storage.clips_dir;
    assert!(dir.starts_with(std::env::var_os("CINDER_QA_OUT").unwrap()), "{}", dir.display());
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join(src.file_name().unwrap());
    std::fs::copy(&src, &clip).unwrap();
    clip
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_links() {
    use crate::links::LinkUi;
    use crate::viewer::{Pane, ViewMsg};
    let clip = library_with_clip();
    let mut s = Stage::new(Size::new(1280.0, 860.0));
    s.app.cloudflared = false;
    s.send(Message::WizardStep(9));
    s.app.cloudflared = false;
    s.shoot("setup-links-missing");
    s.app.cloudflared = true;
    s.shoot("setup-links-installed");
    s.send(Message::WizardClose);
    s.app.toasts.clear();
    s.send(Message::View(ViewMsg::OpenWith(clip.clone(), Pane::Share)));
    s.app.cloudflared = false;
    s.shoot("share-missing");
    s.app.cloudflared = true;
    s.shoot("share-idle");
    s.app.links.insert(clip.clone(), LinkUi::Working { id: 0, stage: cinder_engine::link::Stage::Video(0.4), cancel: Default::default() });
    s.shoot("share-working");
    s.app.links.insert(clip.clone(), LinkUi::Live("https://made-up-words-here.trycloudflare.com/c/AbCdEfGhIjKlMnOpQrStUv".into()));
    s.shoot("share-live");
    s.app.links.insert(clip, LinkUi::Failed("Cloudflare can't be reached. Check your internet connection and try again.".into()));
    s.shoot("share-failed");
}

/// The clip popup: typing in it, its tags, and the popups that take its place.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_clip() {
    use crate::viewer::{Field, Pane, Share, Sheet, ViewMsg};
    use cinder_engine::media::mux::ConvertTarget;
    use iced::keyboard::{key::Named, Key, Modifiers};
    let clip = library_with_clip();
    let ms = Duration::from_millis;
    let v = Message::View;
    let mut s = Stage::new(Size::new(1280.0, 860.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.app.toasts.clear();
    let esc = |s: &mut Stage| s.send(Message::KeyPressed(Key::Named(Named::Escape), Modifiers::empty()));
    let item = |s: &Stage| s.app.library.iter().find(|i| i.path == clip).cloned().unwrap();

    // Rename, from a right click, goes straight to the title.
    s.send(Message::StartRename(clip.clone()));
    assert!(matches!(s.app.viewer.as_ref().unwrap().edit, Some((Field::Title, _))));
    s.send(v(ViewMsg::EditInput("One against five".into())));
    s.shoot("clip-title-typing");
    esc(&mut s);
    assert_ne!(item(&s).title, "One against five", "Esc leaves it as it was");
    s.send(v(ViewMsg::Edit(Field::Title)));
    s.send(v(ViewMsg::EditDone));
    assert_eq!(item(&s).title, "", "a name made up from the file's is not a title");
    s.send(v(ViewMsg::Edit(Field::Title)));
    s.send(v(ViewMsg::EditInput("One against five".into())));
    s.send(v(ViewMsg::EditDone));
    s.send(v(ViewMsg::Edit(Field::Game)));
    s.send(v(ViewMsg::EditInput("Deep Rock Galactic".into())));
    s.send(v(ViewMsg::EditDone));
    s.send(v(ViewMsg::Tagging(true)));
    for t in ["clutch", "funny", "with friends"] {
        s.send(v(ViewMsg::TagInput(t.into())));
        s.send(v(ViewMsg::TagAdd));
    }
    s.send(v(ViewMsg::TagToggle("funny".into())));
    s.send(Message::RefreshLibrary);
    let i = item(&s);
    assert_eq!((i.title.as_str(), i.game.as_str(), i.tags.join("+").as_str()), ("One against five", "Deep Rock Galactic", "clutch+with friends"), "written down");
    s.shoot("clip-tags");
    esc(&mut s);
    assert!(s.app.viewer.is_some() && s.app.viewer.as_ref().unwrap().tagging.is_none(), "Esc shuts the tags first");
    s.shoot("clip");
    s.send(Message::ToggleStar(clip.clone()));
    s.shoot("clip-starred");

    // Folders are told apart by their colour.
    for f in ["Best of", "Deep Rock Galactic"] {
        crate::library::add_folder(&crate::library::open_db(&crate::library::db_path()).unwrap(), f).unwrap();
        s.send(Message::MoveToFolder(clip.clone(), Some(f.into())));
        s.send(Message::RefreshLibrary);
    }
    s.shoot("clip-folder");
    let folder = Point::new(1080.0, 763.0);
    s.click(folder);
    assert_eq!(s.app.choices.as_ref().expect("the folders").marks.len(), s.app.folders.len() + 1);
    s.shoot("clip-folders");
    s.send(Message::CloseMenu);

    // Sharing takes its place, with the file for chats got ready.
    s.app.now = Instant::now();
    s.app.cloudflared = true;
    s.send(v(ViewMsg::ShareOpen));
    s.shoot("share-asks");
    assert!(s.app.viewer.as_ref().unwrap().share.is_none(), "nothing is made before it is asked for");
    s.send(v(ViewMsg::ShareMake));
    s.shoot_after("share-turning", ms(60));
    s.shoot("share");
    match &s.app.viewer.as_ref().unwrap().share {
        Some(Share::Ready { path, .. }) => assert!(path.exists()),
        o => panic!("ready to share, not {o:?}"),
    }
    s.app.viewer.as_mut().unwrap().draggable = true;
    s.shoot("share-draggable");
    // Being made, and stopped.
    let cancel: std::sync::Arc<std::sync::atomic::AtomicBool> = Default::default();
    s.app.viewer.as_mut().unwrap().share = Some(Share::Working { id: u64::MAX, progress: 0.42, cancel: cancel.clone() });
    s.shoot("share-making");
    s.send(v(ViewMsg::ShareStop));
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed) && s.app.viewer.as_ref().unwrap().share.is_none());
    esc(&mut s);
    assert!(s.app.viewer.as_ref().unwrap().sheet.is_none(), "back to the clip");
    // Again, with the copy there already: one popup turning into the other.
    s.shoot("share-back");
    s.app.now = Instant::now();
    s.send(v(ViewMsg::ShareOpen));
    // (From when it was opened: sending takes a while here.)
    for (n, at) in [10, 30, 60, 110, 180].into_iter().enumerate() {
        let mut l = crate::transitions::Layer::new(280, 220);
        l.open(Sheet::Share, s.app.skin);
        s.app.viewer.as_mut().unwrap().sheet = l;
        s.shoot_after(&format!("share-in-{n}"), ms(at));
    }
    s.app.now = Instant::now() + ms(900);
    s.send(v(ViewMsg::SheetClose));
    s.shoot("share-back");

    // Converting: a new clip beside it, known by the same title and tags.
    s.send(v(ViewMsg::ConvertOpen));
    s.shoot("convert");
    s.app.converting.insert(clip.clone(), crate::app::Converting { progress: 0.42, cancel: Default::default() });
    s.shoot("convert-working");
    s.app.converting.clear();
    s.send(v(ViewMsg::ConvertSet(ConvertTarget::Mp4, false)));
    s.send(v(ViewMsg::ConvertStart));
    assert!(s.app.converting.is_empty() && s.app.viewer.as_ref().unwrap().sheet.is_none(), "done, and out of the way");
    let made = clip.with_extension("mp4");
    assert!(made.exists() && clip.exists());
    let copy = s.app.library.iter().find(|i| i.path == made).expect("in the Library").clone();
    assert_eq!((copy.title.as_str(), copy.tags.len()), ("One against five", 2));
    // Elsewhere: named without an ending, and never over the clip itself.
    let out = clip.parent().unwrap().parent().unwrap().join("elsewhere");
    s.send(Message::Convert(clip.clone(), ConvertTarget::Mov, Some(out.clone())));
    assert!(out.with_extension("mov").exists());
    let was = std::fs::read(&clip).unwrap();
    s.app.toasts.clear();
    s.send(Message::Convert(clip.clone(), ConvertTarget::Mp4, Some(clip.clone())));
    assert_eq!(std::fs::read(&clip).unwrap(), was);
    assert!(!s.app.toasts.is_empty(), "and says why");
    s.app.toasts.clear();

    // Stopped, it leaves nothing.
    let before = std::fs::read_dir(clip.parent().unwrap()).unwrap().count();
    let stopped = clip.with_file_name("stopped.mp4");
    let e = cinder_engine::media::mux::convert_watched(&clip, &stopped, ConvertTarget::Mp4, &true.into(), &mut |_| {}).unwrap_err();
    assert_eq!(e.to_string(), cinder_engine::media::mux::CANCELLED);
    assert_eq!(std::fs::read_dir(clip.parent().unwrap()).unwrap().count(), before);

    // Opened for sharing alone, closing it closes everything.
    s.send(v(ViewMsg::Close));
    s.send(v(ViewMsg::OpenWith(clip.clone(), Pane::Share)));
    assert!(matches!(s.app.viewer.as_ref().unwrap().sheet.as_ref(), Some(Sheet::Share)));
    s.shoot_after("share-direct", ms(60));
    esc(&mut s);
    assert!(s.app.viewer.is_none());

    // A tag finds what has it.
    s.send(Message::OpenInLibrary(clip.clone()));
    s.send(v(ViewMsg::TagFind("clutch".into())));
    assert!(s.app.viewer.is_none() && s.app.visible_items().len() == 2);
    s.shoot("tag-found");
}

/// Pictures of every shape on Home and in the Library, sharp once they are
/// on screen, and a clip playing under the pointer.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_previews() {
    let clip = library_with_clip();
    for (name, size) in [("Apex Legends", "2560x1440"), ("Ultrawide", "3440x1440"), ("Phone", "1080x1920"), ("Old game", "1440x1080")] {
        let to = clip.with_file_name(format!("{name}_2026-12-18_14-08-34_clip.mkv"));
        let from = format!("testsrc2=s={size}:r=60:d=4");
        let words = "drawtext=text='Kill feed  PlayerOne > PlayerTwo  245 m':x=w/3:y=h/3:fontsize=h/42:fontcolor=white:box=1:boxcolor=black@0.6";
        assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", &from, "-vf", words, "-g", "60", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]).arg(&to).status().unwrap().success());
    }
    let mut s = Stage::new(Size::new(1440.0, 960.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.app.toasts.clear();
    let away = Point::new(2.0, 2.0);
    s.shoot("home-small-stills");
    s.shoot("home");
    s.send(Message::SelectTab(crate::app::Tab::Clips));
    s.shoot("clips-small-stills");
    let sharp = s.app.library.iter().filter(|i| s.app.stills.get(&i.path).is_some()).count();
    assert_eq!(sharp, s.app.library.len(), "every card on screen has a sharp still");
    s.shoot("clips");

    // The pointer crossing a card starts nothing; resting on it plays it.
    let card = Point::new(400.0, 220.0);
    s.input(card, &[Event::Mouse(mouse::Event::CursorMoved { position: card })]);
    let path = s.app.library.iter().map(|i| i.path.clone()).find(|p| s.app.hover.on(p).is_some()).expect("it plays");
    let watch = |s: &mut Stage, over: Duration| {
        let t = Instant::now();
        while t.elapsed() < over {
            s.input(card, &[Event::Window(iced::window::Event::RedrawRequested(Instant::now()))]);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let at = |s: &Stage| s.app.hover.on(&path).and_then(|p| p.showing()).expect("a frame");
    watch(&mut s, Duration::from_millis(700));
    let (from, t) = (at(&s), Instant::now());
    watch(&mut s, Duration::from_millis(1000));
    let (to, took) = (at(&s), t.elapsed().as_secs_f64());
    println!("{:.3} s of video in {took:.3} s", to.0 - from.0);
    assert!((to.0 - from.0 - took).abs() < 0.08, "at normal speed: {from:?} {to:?}");
    assert_eq!(to.1, 1.0, "all the way in");
    // At the end it starts again.
    let mut again = false;
    for _ in 0..14 {
        let was = at(&s).0;
        watch(&mut s, Duration::from_millis(250));
        again |= at(&s).0 < was;
    }
    assert!(again && at(&s).0 > 0.0);
    // Off it and back at once: it goes on.
    s.shoot("clips-playing");
    watch(&mut s, Duration::from_millis(600));
    assert_eq!(at(&s).1, 1.0);
    // Away: it fades, then is gone, and later so is the decoder.
    s.input(away, &[Event::Mouse(mouse::Event::CursorMoved { position: away })]);
    s.send(Message::Frame(Instant::now()));
    assert!(s.app.hover.on(&path).is_none() && !s.app.hover.is_animating());
    // In the popup, corners are the picture's own.
    for name in ["Ultrawide", "Phone"] {
        let p = s.app.library.iter().map(|i| i.path.clone()).find(|p| p.to_string_lossy().contains(name)).unwrap();
        s.send(Message::SelectItem(Some(p)));
        s.shoot(&format!("popup-{name}"));
        s.send(Message::View(crate::viewer::ViewMsg::Close));
    }
}

/// A clip being saved: said at once, then how it went in the same place,
/// and the clip in the list without looking through the folders.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_saving() {
    use cinder_engine::Event;
    let clip = library_with_clip();
    let mut s = Stage::new(Size::new(1280.0, 860.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.send(Message::SelectTab(crate::app::Tab::Clips));
    s.app.toasts.clear();
    let new = clip.with_file_name("Deep Rock Galactic_2026-12-22_20-00-00_clip.mkv");
    s.send(Message::Engine(Event::ClipSaving { path: new.clone() }));
    s.shoot_after("saving", Duration::from_millis(700));
    std::fs::copy(&clip, &new).unwrap();
    // The first look at the Library, before the folders are read again.
    let bytes = std::fs::metadata(&new).unwrap().len();
    let t = Instant::now();
    {
        let mut db = crate::library::open_db(&crate::library::db_path()).unwrap();
        crate::library::add_capture(&mut db, &s.app.config, &new, Some("Deep Rock Galactic")).unwrap();
        println!("in the Library after {:?}", t.elapsed());
        let items = crate::library::items(&db).unwrap();
        let i = items.iter().find(|i| i.path == new).unwrap();
        assert_eq!((i.game.as_str(), i.folder.as_deref(), i.kind), ("Deep Rock Galactic", Some("Deep Rock Galactic"), cinder_core::cleanup::MediaKind::Clip));
        assert!(i.duration.is_some_and(|d| d > 1.0) && i.width > 0 && i.audio_tracks == 2, "all there is to show");
        // Known already, what was said about it stays.
        crate::library::set_starred(&db, &new, true).unwrap();
        crate::library::add_capture(&mut db, &s.app.config, &new, Some("Deep Rock Galactic")).unwrap();
        assert!(crate::library::items(&db).unwrap().iter().any(|i| i.path == new && i.starred));
    }
    let saved = |path: &PathBuf| Event::ClipSaved { path: path.clone(), duration: Duration::from_secs(8), bytes, game: Some("Deep Rock Galactic".into()), buffer_cleared: false, started: std::time::SystemTime::now() };
    s.send(Message::Engine(saved(&new)));
    assert_eq!((s.app.toasts.len(), s.app.toasts[0].title.as_str()), (1, "Clip saved"), "in the same place");
    assert!(s.app.arrived(&new) <= 1.0 && s.app.library.iter().any(|i| i.path == new));
    // (Sending waits for everything here: the start of it again.)
    s.app.toasts[0].settled = Some(Instant::now());
    s.shoot_after("saved-turning", Duration::from_millis(60));
    s.shoot_after("saved", Duration::from_millis(900));
    // One that can't be saved says why, there too; one that was closed anew.
    s.app.toasts.clear();
    let bad = clip.with_file_name("bad.mkv");
    s.send(Message::Engine(Event::ClipSaving { path: bad.clone() }));
    let full = std::io::Error::from_raw_os_error(28);
    s.send(Message::Engine(Event::ClipFailed { path: bad.clone(), error: format!("Could not save the clip: {full}") }));
    assert_eq!(s.app.toasts.len(), 1);
    assert!(s.app.toasts[0].kind == crate::app::ToastKind::Error && s.app.toasts[0].busy.is_none());
    s.shoot_after("not-saved", Duration::from_millis(900));
    s.app.toasts.clear();
    s.send(Message::Engine(Event::ClipSaving { path: bad.clone() }));
    s.app.toasts.clear();
    s.send(Message::Engine(saved(&new)));
    assert_eq!(s.app.toasts.len(), 1);
}

/// The same popups in the smallest window.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_clip_small() {
    use crate::viewer::{Pane, ViewMsg};
    let clip = library_with_clip();
    let v = Message::View;
    let mut s = Stage::new(Size::new(900.0, 640.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.app.toasts.clear();
    s.send(Message::OpenInLibrary(clip.clone()));
    s.shoot("small-clip");
    s.send(v(ViewMsg::TrimOpen));
    s.shoot("small-trim");
    s.send(v(ViewMsg::OpenWith(clip.clone(), Pane::Share)));
    s.app.links.insert(clip.clone(), crate::links::LinkUi::Live("https://made-up-words-here.trycloudflare.com/c/AbCdEfGhIjKlMnOpQrStUv".into()));
    s.shoot("small-share");
    s.app.links.clear();
    s.send(v(ViewMsg::Close));
    s.send(Message::OpenInLibrary(clip));
    s.send(v(ViewMsg::ConvertOpen));
    s.shoot("small-convert");
}

/// Two clips, music from one of them, and a few cuts, in the Editor.
fn editor_stage() -> Stage {
    use crate::editor::EdMsg;
    let clip = library_with_clip();
    let mut s = Stage::new(Size::new(1440.0, 960.0));
    s.send(Message::WizardClose);
    s.send(Message::Ed(EdMsg::Add(clip.clone())));
    for t in [2.0, 5.0] {
        s.send(Message::Ed(EdMsg::Seek(t)));
        s.send(Message::Ed(EdMsg::Split));
    }
    s.app.editor.timeline.add_music(clip, 4.0, 1.0);
    s.send(Message::Ed(EdMsg::Select(None)));
    s.app.toasts.clear();
    s
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_editor() {
    use crate::editor::{EdMsg, Track};
    use iced::keyboard::Modifiers;
    let mut s = editor_stage();
    s.shoot("editor");
    // Where things are: the timeline is at the bottom of the page.
    let (x0, video) = (430.0, 740.0);
    let lane = Point::new(300.0, video + 50.0);
    s.click(lane);
    assert_eq!(s.app.editor.track, Some(Track::Audio(0)), "clicking a header selects its track");
    let undo = |s: &mut Stage| s.send(Message::Ed(EdMsg::Undo));
    s.key("m", Modifiers::empty());
    assert!(s.app.editor.timeline.lanes[0].muted && !s.app.config.editor.preview_muted);
    s.shoot("editor-track");
    // A slider moved in many steps is one undo; the mute is another.
    for g in 1..20 {
        s.send(Message::Ed(EdMsg::LaneGain(0, -(g as f32))));
    }
    undo(&mut s);
    assert!(s.app.editor.timeline.lanes[0].gain_db == 0.0 && s.app.editor.timeline.lanes[0].muted);
    undo(&mut s);
    assert!(!s.app.editor.timeline.lanes[0].muted);
    s.click(lane);
    s.click(lane);
    assert!(s.app.editor.renaming.is_some(), "a double click renames");
    s.send(Message::Ed(EdMsg::LaneRenameInput("Teammates".into())));
    s.shoot("editor-rename");
    s.click(Point::new(x0, video));
    assert_eq!(s.app.editor.timeline.lanes[0].title(), "Teammates");
    assert!(s.app.editor.track.is_none() && s.app.editor.selected_count() == 1);
    // Its sound is picked on its own.
    let id = s.app.editor.selected;
    s.click(Point::new(x0, video + 50.0));
    let sound = s.app.editor.selected.and_then(|i| s.app.editor.timeline.piece(i)).expect("a sound");
    assert_eq!((Some(sound.clip), s.app.editor.selected_count()), (id, 1));
    let first = s.app.editor.timeline.clips[0].id;
    s.press(Point::new(x0, video));
    s.to(Point::new(x0 + 40.0, video));
    s.to(Point::new(x0 + 640.0, video));
    s.shoot("editor-drag");
    s.release(Point::new(x0 + 640.0, video));
    assert_ne!(s.app.editor.timeline.clips[0].id, first, "dropped further along");
    s.send(Message::Ed(EdMsg::Panel(crate::editor::Panel::Audio)));
    s.shoot("editor-mixer");
}

/// Texts in the viewer and in the exported file, side by side: same place,
/// same size, same look.
/// One track's sound picked, cut, deleted and put back by hand.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_sound() {
    use crate::editor::EdMsg;
    use iced::keyboard::{key::Named, Key, Modifiers};
    let mut s = editor_stage();
    s.shoot("sound-before");
    // Each track more makes the timeline taller, up from the bottom.
    let video = 733.0 - (s.app.editor.timeline.shown_lanes().len() - 1) as f32 * 17.0;
    let lane = video + 50.0;
    let clips = s.app.editor.timeline.clips.len();
    let k = s.app.editor.timeline.shown_lanes()[0];
    let pieces = |s: &Stage| s.app.editor.timeline.piece_views(0, k).len();
    // Where a time is on the lanes, found from the pieces' own hit test.
    s.send(Message::Ed(EdMsg::Seek(0.0)));
    let x0 = 430.0;
    s.click(Point::new(x0, lane));
    let first = s.app.editor.timeline.piece(s.app.editor.selected.unwrap()).unwrap();
    let at = first.start + (first.end - first.start) * 0.4;
    s.send(Message::Ed(EdMsg::Seek(at)));
    s.key("s", Modifiers::empty());
    assert_eq!((s.app.editor.timeline.clips.len(), pieces(&s)), (clips, 2), "only that track is cut");
    s.send(Message::Ed(EdMsg::Seek(first.start + (first.end - first.start) * 0.7)));
    s.key("s", Modifiers::empty());
    assert_eq!(pieces(&s), 3);
    s.send(Message::Ed(EdMsg::PieceGain(-9.0)));
    s.send(Message::Ed(EdMsg::PieceFade(true, 1.0)));
    s.shoot("sound-cut");
    let mid = s.app.editor.timeline.piece_views(0, k)[1].id;
    s.send(Message::Ed(EdMsg::Select(Some(mid))));
    s.send(Message::KeyPressed(Key::Named(Named::Backspace), Modifiers::empty()));
    assert_eq!((s.app.editor.timeline.clips.len(), pieces(&s)), (clips, 2), "Backspace takes out the piece, not the clip");
    // A right click offers what can be done with a piece.
    let p = Point::new(x0, lane);
    s.to(p);
    s.event(p, mouse::Event::ButtonPressed(mouse::Button::Right));
    assert!(matches!(s.app.menu.as_ref().map(|m| &m.target), Some(crate::views::menu::MenuTarget::EditorPiece(_))));
    s.shoot("sound-menu");
    s.send(Message::CloseMenu);
    s.send(Message::Ed(EdMsg::Undo));
    assert_eq!(pieces(&s), 3);
    s.send(Message::Ed(EdMsg::Redo));
    s.send(Message::Ed(EdMsg::RestoreSound(first.clip, k)));
    assert_eq!(pieces(&s), 1);
    // The picture still picks and cuts the whole clip.
    s.click(Point::new(x0, video));
    s.key("s", Modifiers::empty());
    assert_eq!(s.app.editor.timeline.clips.len(), clips + 1);
    s.send(Message::Ed(EdMsg::Undo));
    s.send(Message::Ed(EdMsg::Panel(crate::editor::Panel::Clip)));
    s.shoot("editor-clip");
    // Moved to the trash: a toast, not a banner.
    s.send(Message::SelectTab(crate::app::Tab::Clips));
    s.app.toasts.clear();
    s.send(Message::RefreshLibrary);
    let clip = s.app.library.iter().find(|i| i.is_video()).unwrap().path.clone();
    s.send(Message::TrashConfirmed(vec![clip.clone()]));
    assert!(s.app.toasts.iter().any(|t| t.undo) && !clip.exists());
    s.shoot("toast-trash");
    // Half way out, its icons as faint as the rest.
    for t in &mut s.app.toasts {
        t.visible.go_mut(false, Instant::now() + Duration::from_millis(2850));
    }
    s.shoot("toast-leaving");
    s.send(Message::UndoTrash);
    assert!(clip.exists());
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_text() {
    use crate::editor::EdMsg;
    use cinder_core::timeline::{TextBacking, TextItem, TextWeight};
    use cinder_engine::media::render;
    use iced::keyboard::Modifiers;
    let mut s = editor_stage();
    // The picture is where the pointer goes for it below.
    s.app.editor.panel_w = Some(340.0);
    s.send(Message::Ed(EdMsg::Seek(1.0)));
    s.key("t", Modifiers::empty());
    let id = s.app.editor.selected.expect("the new text is selected");
    assert_eq!(s.app.editor.timeline.text(id).unwrap().text, "Your text");
    // Typing replaces the words, which are selected; one undo takes it back.
    for c in "Clutch!".chars() {
        s.send(Message::Ed(EdMsg::Typed(iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert(c)))));
    }
    assert_eq!(s.app.editor.timeline.text(id).unwrap().text, "Clutch!");
    s.shoot("text");
    // Dragged on the picture, then resized by a corner: one undo each.
    let at = |s: &Stage| s.app.editor.timeline.text(id).map(|t| (t.x, t.y, t.size)).unwrap();
    let before = at(&s);
    let mid = Point::new(658.0, 430.0);
    s.press(mid);
    s.to(mid + iced::Vector::new(-60.0, -20.0));
    s.to(mid + iced::Vector::new(-150.0, -200.0));
    s.shoot("text-moved");
    s.release(mid + iced::Vector::new(-150.0, -200.0));
    let moved = at(&s);
    assert!((moved.0 - before.0 + 0.2).abs() < 0.03 && moved.1 < before.1 - 0.35, "{before:?} {moved:?}");
    s.send(Message::Ed(EdMsg::Undo));
    assert_eq!(at(&s), before);
    // A press that goes nowhere leaves nothing to undo, and redo alone.
    assert!(s.app.editor.can_redo());
    s.click(mid);
    assert!(s.app.editor.can_redo());
    s.send(Message::Ed(EdMsg::Undo));
    assert_eq!(s.app.editor.timeline.text(id).unwrap().text, "Your text");
    s.send(Message::Ed(EdMsg::Undo));
    assert!(s.app.editor.timeline.texts.is_empty() && s.app.editor.typing.is_none());

    // A slider that first snaps to where it was still gets its own step.
    let (tl, steps) = (s.app.editor.timeline.clone(), s.app.editor.can_undo());
    for p in [0.01, 0.03, 0.2, 0.5] {
        s.send(Message::Ed(EdMsg::LanePan(0, p)));
    }
    assert_eq!(s.app.editor.timeline.lanes[0].pan, 0.5);
    s.send(Message::Ed(EdMsg::Undo));
    assert!(s.app.editor.timeline == tl && s.app.editor.can_undo() == steps);
    // Words ending in an empty line stay in step with their field.
    s.key("t", Modifiers::empty());
    let id = s.app.editor.selected.unwrap();
    let edit = |s: &mut Stage, e| s.send(Message::Ed(EdMsg::Typed(iced::widget::text_editor::Action::Edit(e))));
    edit(&mut s, iced::widget::text_editor::Edit::Insert('G'));
    edit(&mut s, iced::widget::text_editor::Edit::Enter);
    edit(&mut s, iced::widget::text_editor::Edit::Enter);
    s.send(Message::Ed(EdMsg::Select(None)));
    s.send(Message::Ed(EdMsg::EditText(id)));
    edit(&mut s, iced::widget::text_editor::Edit::Insert('W'));
    assert_eq!(s.app.editor.timeline.text(id).unwrap().text, "W", "the words were selected, so typing replaced them");

    // The exporter against the viewer, on a black clip.
    let black = s.out.join("black.mkv");
    let ok = std::process::Command::new("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", "color=black:s=1280x720:r=30:d=1", "-c:v", "libx264"]).arg(&black).status().unwrap();
    assert!(ok.success());
    let mut tl = cinder_core::timeline::Timeline::default();
    tl.add_clip(black, 1.0, 1280, 720, 30.0, 0);
    let base = TextItem { at: 0.0, len: 1.0, ..TextItem::default() };
    tl.texts = vec![
        TextItem { id: 91, text: "Outline gy".into(), x: 0.25, y: 0.2, size: 0.1, ..base.clone() },
        TextItem { id: 92, text: "Shadow, Größe".into(), x: 0.72, y: 0.2, size: 0.07, backing: TextBacking::Shadow, weight: TextWeight::SemiBold, color: 0xFFD84D, ..base.clone() },
        TextItem { id: 93, text: "Two lines\nin a box: 100%".into(), x: 0.3, y: 0.6, size: 0.09, backing: TextBacking::Box, weight: TextWeight::Regular, ..base.clone() },
        TextItem { id: 94, text: "It's 'plain' \\ %{n}".into(), x: 0.75, y: 0.6, size: 0.05, backing: TextBacking::None, color: 0x4DA3FF, ..base.clone() },
        TextItem { id: 95, text: "GG 日本語".into(), x: 0.75, y: 0.85, size: 0.08, backing: TextBacking::None, ..base },
    ];
    s.app.editor.timeline = tl;
    s.app.editor.playhead = 0.5;
    s.app.editor.select_only(None);
    let seen = s.titles(Size::new(1280.0, 720.0));
    seen.save(s.out.join("title-preview.png")).unwrap();
    let burn = render::Burn { overlay: Default::default(), accent: 0, titles: crate::titles::for_export(&s.app.editor.timeline) };
    let out = s.out.join("titles.mp4");
    let plan = render::plan_with(&s.app.editor.timeline, &out, Some(&burn)).unwrap();
    render::run(&plan, |_| {}, &std::sync::atomic::AtomicBool::new(false)).unwrap();
    assert!(!plan.text_files[0].0.exists(), "its files are removed");
    let png = s.out.join("title-export.png");
    assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-ss", "0.5", "-i"]).arg(&out).args(["-frames:v", "1"]).arg(&png).status().unwrap().success());
    let made = image::open(&png).unwrap().to_rgba8();
    // The bounds of what is lit in each text's own area.
    let lit = |img: &image::RgbaImage, (x0, y0, x1, y1): (u32, u32, u32, u32)| {
        let mut b = (u32::MAX, u32::MAX, 0, 0);
        for (x, y, p) in img.enumerate_pixels().filter(|(x, y, _)| (x0..x1).contains(x) && (y0..y1).contains(y)) {
            if p.0[..3].iter().any(|c| *c > 110) {
                b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
        }
        b
    };
    for (name, area) in [("outline", (0, 0, 640, 300)), ("shadow", (640, 0, 1280, 300)), ("box", (0, 300, 640, 720)), ("plain", (640, 340, 1280, 510)), ("japanese", (640, 520, 1280, 720))] {
        let (a, b) = (lit(&seen, area), lit(&made, area));
        println!("{name}: viewer {a:?}, export {b:?}");
        let far = [(a.0, b.0), (a.1, b.1), (a.2, b.2), (a.3, b.3)].into_iter().map(|(p, q)| p.abs_diff(q)).max().unwrap();
        assert!(far <= if name == "japanese" { 12 } else { 3 }, "{name} is {far} px off");
    }
}

/// Transitions on the timeline: added from the + on a cut, resized, slid,
/// changed and removed, each one undo.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_transitions() {
    use crate::editor::EdMsg;
    use cinder_core::timeline::TransitionKind;
    let mut s = editor_stage();
    let find = |s: &Stage| s.app.editor.timeline.transitions();
    let length = s.app.editor.timeline.duration();
    // The first cut, at 2 s.
    let y = 755.0;
    // (The lanes start at 419; one picture first, to know their scale.)
    s.shoot("transition-plus");
    let x = 419.0 + 2.0 * s.app.editor.pps();
    s.to(Point::new(x - 14.0, y));
    s.shoot("transition-plus");
    s.click(Point::new(x, y));
    let t = find(&s)[0];
    assert_eq!((t.index, t.cut), (1, 2.0));
    assert_eq!(s.app.editor.selected, Some(t.id));
    assert!((t.start..t.end).contains(&s.app.editor.playhead), "the playhead goes there to show it");
    s.to(Point::new(x + 330.0, y));
    s.shoot("transition");
    // Longer from the panel, then its end dragged further.
    s.send(Message::Ed(EdMsg::TransitionLen(1.0)));
    assert!((find(&s)[0].len() - 1.0).abs() < 1e-6);
    let edge = x + 0.5 * s.app.editor.pps() - 3.0;
    let was = find(&s)[0];
    s.press(Point::new(edge, y));
    s.to(Point::new(edge + 60.0, y));
    s.shoot("transition-resize");
    s.release(Point::new(edge + 60.0, y));
    let now = find(&s)[0];
    assert!(now.end > was.end + 0.1 && now.start == was.start, "its end can be dragged: {was:?} {now:?}");
    let wide = find(&s)[0];
    s.send(Message::Ed(EdMsg::Undo));
    assert!((find(&s)[0].len() - 1.0).abs() < 1e-6, "one undo for the drag");
    s.send(Message::Ed(EdMsg::Redo));
    assert_eq!(find(&s)[0], wide);
    // Slid along the cut: same length.
    s.press(Point::new(edge - 40.0, y));
    s.to(Point::new(edge - 60.0, y));
    s.to(Point::new(edge - 80.0, y));
    s.release(Point::new(edge - 80.0, y));
    let slid = find(&s)[0];
    assert!(slid.start < wide.start && (slid.len() - wide.len()).abs() < 1e-6, "{wide:?} {slid:?}");
    s.send(Message::Ed(EdMsg::TransitionKind(TransitionKind::Slide)));
    s.shoot("transition-kind");
    // The next one starts out the same kind; both selected at once.
    let third = s.app.editor.timeline.clips[2].id;
    s.send(Message::Ed(EdMsg::AddTransition(third)));
    assert_eq!(find(&s)[1].kind, TransitionKind::Slide);
    s.send(Message::Ed(EdMsg::SelectToggle(slid.id)));
    s.send(Message::Ed(EdMsg::TransitionKind(TransitionKind::Zoom)));
    assert!(find(&s).iter().all(|t| t.kind == TransitionKind::Zoom));
    s.shoot("transition-both");
    // The clips' edges can still be trimmed above a transition.
    let first = s.app.editor.timeline.clips[0].id;
    s.press(Point::new(x - 4.0, 730.0));
    s.to(Point::new(x - 60.0, 730.0));
    s.shoot("transition-trim");
    s.release(Point::new(x - 60.0, 730.0));
    assert_eq!(s.app.editor.selected, Some(first));
    assert!(s.app.editor.timeline.duration() < length - 0.3);
    s.send(Message::Ed(EdMsg::Undo));
    s.send(Message::Ed(EdMsg::Select(Some(find(&s)[0].id))));
    let other = find(&s)[1].id;
    s.send(Message::Ed(EdMsg::SelectToggle(other)));
    assert_eq!(s.app.editor.timeline.duration(), length, "nothing moved");
    s.send(Message::Ed(EdMsg::Delete));
    assert!(find(&s).is_empty() && s.app.editor.timeline.clips.len() == 3);
    s.send(Message::Ed(EdMsg::Undo));
    assert_eq!(find(&s).len(), 2);
}

/// While recording with sound playing, only what is on screen may ask for
/// frames. Also what an error looks like.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_recording() {
    use crate::app::{Tab, ToastKind};
    use cinder_engine::Event;
    library_with_clip();
    let mut s = Stage::new(Size::new(1440.0, 960.0));
    s.send(Message::WizardClose);
    s.app.toasts.clear();
    let mut status = s.app.status.clone();
    status.recording = cinder_engine::RecordingState::Recording;
    s.send(Message::Engine(Event::Status(status)));
    let loud = || {
        let mut l = cinder_engine::protocol::TrackLevels::default();
        l.mic_input.peak = 0.8;
        l.mic_input.rms = 0.5;
        Message::Engine(Event::Levels(l))
    };
    for (tab, frames) in [(Tab::Home, false), (Tab::Library, false), (Tab::Audio, true), (Tab::Home, false)] {
        s.send(Message::SelectTab(tab));
        s.send(loud());
        // Page changes are over, and no notification is up (the other tests
        // here share the Library, and may have caused one).
        s.app.toasts.clear();
        // (The last frame lets go of what has left the screen.)
        s.send(Message::Frame(Instant::now() + Duration::from_secs(5)));
        assert_eq!((s.app.is_animating(), s.app.pulses()), (frames, !frames), "{tab:?}");
    }
    s.shoot("recording");
    let full = std::io::Error::from_raw_os_error(28);
    s.app.toasts.clear();
    s.send(Message::Engine(Event::Error(format!("Could not save the clip: {full}"))));
    assert_eq!(s.app.toasts[0].kind, ToastKind::Error);
    s.shoot("error");
}

/// The keystroke overlay: its layout page, then every part with keys up and
/// down as the Editor's viewer draws it and as an export burns it in.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_overlay() {
    use crate::editor::EdMsg;
    use crate::views::overlay::{KeyState, Preview};
    use cinder_core::overlay::*;
    use cinder_engine::media::render;
    use iced::keyboard::{key::Named, Key, Modifiers};
    let clip = library_with_clip();
    let mut s = Stage::new(Size::new(1280.0, 960.0));
    s.send(Message::WizardClose);
    s.app.toasts.clear();
    s.send(Message::SelectSettings(crate::app::SettingsPage::Overlay));
    s.send(Message::SelectTab(crate::app::Tab::Settings));
    s.send(Message::OverlayAdd(WidgetKind::History));
    s.shoot("overlay-page");
    let press = |s: &mut Stage, k: Named, m: Modifiers| s.send(Message::KeyPressed(Key::Named(k), m));
    let i = s.app.overlay_selected.unwrap();
    let was = s.app.config.overlay.widgets[i].x;
    press(&mut s, Named::ArrowLeft, Modifiers::SHIFT);
    assert!(s.app.config.overlay.widgets[i].x < was);
    press(&mut s, Named::Backspace, Modifiers::empty());
    assert!(s.app.config.overlay.widgets.iter().all(|w| w.kind != WidgetKind::History));
    s.send(Message::OverlayAdd(WidgetKind::History));
    press(&mut s, Named::Escape, Modifiers::empty());
    assert_eq!(s.app.overlay_selected, None);
    press(&mut s, Named::Delete, Modifiers::empty());
    assert_eq!(s.app.config.overlay.widgets.len(), 3, "nothing selected, nothing removed");

    // All three, large enough to judge.
    let mut widgets = vec![
        Widget { kind: WidgetKind::Keyboard, x: 0.04, y: 0.45, w: 0.28, opacity: 0.9 },
        Widget { kind: WidgetKind::Mouse, x: 0.36, y: 0.5, w: 0.1, opacity: 0.9 },
        Widget { kind: WidgetKind::History, x: 0.75, y: 0.5, w: 0.2, opacity: 0.9 },
    ];
    settle(&mut widgets, 16.0 / 9.0);
    let e = |t, code, down| KeyEvent { t, code, down };
    // Typing that ends with W, Shift, the left button and a side button held.
    let track = KeyTrack {
        events: vec![e(0.1, 18, true), e(0.15, 18, false), e(0.3, KEY_LEFTCTRL, true), e(0.35, KEY_LEFTALT, true), e(0.4, KEY_LEFTSHIFT, true), e(0.45, 28, true), e(0.5, 28, false), e(0.55, KEY_LEFTALT, false), e(0.6, 46, true), e(0.65, 46, false), e(0.7, KEY_LEFTCTRL, false), e(0.75, KEY_LEFTSHIFT, false), e(1.0, 19, true), e(1.05, 19, false), e(1.2, KEY_LEFTSHIFT, true), e(1.3, 17, true), e(1.4, BTN_LEFT, true), e(1.45, BTN_SIDE, true)],
    };
    let size = Size::new(1280.0, 720.0);
    let theme = s.app.theme(iced::window::Id::unique());
    for (name, keys) in [("up", KeyState::default()), ("down", KeyState { down: track.down_at(1.5), recent: track.recent(1.5, HISTORY_LIFE, HISTORY_SLOTS) })] {
        let layer: iced::Element<'_, Message> = iced::widget::Canvas::new(Preview { skin: s.app.skin, widgets: widgets.clone(), keys, aspect: 16.0 / 9.0 }).width(iced::Length::Fill).height(iced::Length::Fill).into();
        let mut ui = UserInterface::build(layer, size, Cache::new(), &mut s.renderer);
        ui.draw(&mut s.renderer, &theme, &Style { text_color: iced::Color::WHITE }, mouse::Cursor::Unavailable);
        let px = s.renderer.screenshot(Size::new(1280, 720), 1.0, iced::Color::from_rgb8(0x50, 0x60, 0x70));
        image::RgbaImage::from_raw(1280, 720, px).unwrap().save(s.out.join(format!("overlay-preview-{name}.png"))).unwrap();
    }

    track.save(&clip).unwrap();
    s.send(Message::Ed(EdMsg::Add(clip)));
    s.app.editor.timeline.export.keys = true;
    let a = s.app.skin.accent.into_rgba8();
    let accent = u32::from_be_bytes([0, a[0], a[1], a[2]]);
    let burn = render::Burn { overlay: Overlay { enabled: true, widgets }, accent, titles: Vec::new() };
    let out = s.out.join("overlay.mp4");
    let plan = render::plan_with(&s.app.editor.timeline, &out, Some(&burn)).unwrap();
    render::run(&plan, |_| {}, &std::sync::atomic::AtomicBool::new(false)).unwrap();
    let png = s.out.join("overlay-export.png");
    assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-ss", "1.5", "-i"]).arg(&out).args(["-frames:v", "1"]).arg(&png).status().unwrap().success());
}

/// The Audio page and every Settings tab, "Advanced" closed and open, at the
/// usual window sizes and once in a very tall window to see all of each.
fn settings_at(sizes: &[(f32, f32)]) {
    use crate::app::{Drawer, SettingsPage, Tab};
    use cinder_engine::PlayingApp;
    let playing = |name: &str, game: Option<&str>| PlayingApp {
        node: 1,
        name: name.into(),
        matcher: name.to_lowercase(),
        track: game.map(|_| "Game".into()),
        game: game.map(str::to_string),
        blocked: false,
        pid: None,
        binary: name.to_lowercase(),
        app_id: String::new(),
    };
    for &(w, h) in sizes {
        let mut s = Stage::new(Size::new(w, h));
        s.send(Message::WizardClose);
        s.app.toasts.clear();
        let pages = [
            ("audio", None, Drawer::Audio),
            ("general", Some(SettingsPage::General), Drawer::General),
            ("capture", Some(SettingsPage::Capture), Drawer::Capture),
            ("hotkeys", Some(SettingsPage::Hotkeys), Drawer::Hotkeys),
            ("storage", Some(SettingsPage::Storage), Drawer::Storage),
            ("games", Some(SettingsPage::Games), Drawer::Games),
            ("appearance", Some(SettingsPage::Appearance), Drawer::Appearance),
        ];
        for (name, page, drawer) in pages {
            match page {
                Some(p) => {
                    s.send(Message::SelectTab(Tab::Settings));
                    s.send(Message::SelectSettings(p));
                }
                None => s.send(Message::SelectTab(Tab::Audio)),
            }
            let size = format!("{w}x{h}");
            s.app.toasts.clear();
            s.shoot(&format!("{name}-{size}"));
            s.send(Message::ToggleDrawer(drawer));
            s.app.toasts.clear();
            s.shoot(&format!("{name}-open-{size}"));
            s.send(Message::ToggleDrawer(drawer));
        }
        // With apps playing, then with tracks of their own and a changed setting.
        s.app.playing = vec![playing("Discord", None), playing("Spotify", None), playing("Deep Rock Galactic", Some("Deep Rock Galactic"))];
        s.send(Message::SelectTab(Tab::Audio));
        let audio = s.app.config.audio.clone();
        s.app.config.audio.app_tracks.clear();
        s.app.toasts.clear();
        s.shoot(&format!("audio-playing-{w}x{h}"));
        s.app.config.audio.app_tracks_enabled = true;
        s.app.config.audio.app_tracks = vec!["discord".into()];
        s.app.config.audio.sync_offset_ms = 40;
        s.app.config.audio.mic_noise_gate_db = Some(-45.0);
        s.send(Message::ToggleDrawer(Drawer::Audio));
        s.app.toasts.clear();
        s.shoot(&format!("audio-tracks-{w}x{h}"));
        s.send(Message::ToggleDrawer(Drawer::Audio));
        s.app.config.audio = audio;
    }
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_settings() {
    settings_at(&[(1440.0, 960.0), (1280.0, 820.0), (900.0, 640.0)]);
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_settings_large() {
    settings_at(&[(1920.0, 1080.0), (1280.0, 2900.0), (900.0, 3200.0)]);
}

/// Popups and menus coming and going, and lists opened on a scrolled page.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_popups() {
    use crate::app::{Drawer, SettingsPage, Tab};
    use crate::viewer::{Pane, ViewMsg};
    let clip = library_with_clip();
    let ms = Duration::from_millis;
    let mut s = Stage::new(Size::new(1000.0, 640.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.app.toasts.clear();

    // On a scrolled page a list opens at its button, not where the button
    // was before scrolling.
    s.send(Message::SelectTab(Tab::Settings));
    s.send(Message::SelectSettings(SettingsPage::General));
    let mid = Point::new(700.0, 400.0);
    s.shoot("list-before");
    s.to(mid);
    s.event(mid, mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -200.0 } });
    let mut hit = None;
    'look: for y in (60..600).step_by(12) {
        for x in [880.0, 920.0, 950.0] {
            let p = Point::new(x, y as f32);
            s.to(p);
            s.event(p, mouse::Event::ButtonPressed(mouse::Button::Left));
            if let Some(c) = s.app.choices.as_ref() {
                hit = Some((p, c.at));
                break 'look;
            }
            // (Not let go over whatever this is, so nothing is changed.)
            s.event(Point::new(2.0, 2.0), mouse::Event::ButtonReleased(mouse::Button::Left));
        }
    }
    let (p, at) = hit.expect("a list on this page");
    assert!(at.contains(p), "the list is for a button at {at:?}, clicked at {p:?}");
    s.shoot("list-scrolled");
    s.send(Message::CloseMenu);
    assert!(s.app.choices.is_none(), "closed at once, to the app");
    s.shoot_after("list-leaving", ms(20));

    // A dialog, a third of the way in, there, and on its way out.
    s.send(Message::SelectTab(Tab::Clips));
    s.app.now = Instant::now();
    s.send(Message::NewFolderDraft(Some("Best of".into())));
    s.shoot_after("dialog-in-1", ms(15));
    s.shoot_after("dialog-in-2", ms(60));
    s.shoot("dialog");
    s.send(Message::NewFolderDraft(None));
    s.shoot_after("dialog-out-1", ms(10));
    s.shoot_after("dialog-out-2", ms(60));
    // What is behind it can be used while it leaves.
    s.send(Message::NewFolderDraft(Some("Best of".into())));
    s.app.now = Instant::now() + ms(500);
    s.send(Message::NewFolderDraft(None));
    s.app.now = Instant::now();
    s.click(Point::new(38.0, 98.0));
    assert_eq!(s.app.tab, Tab::Home, "a leaving popup takes no clicks");

    // The clip popup keeps its picture while it goes.
    s.send(Message::View(ViewMsg::OpenWith(clip.clone(), Pane::Share)));
    s.shoot("clip");
    s.send(Message::View(ViewMsg::Close));
    assert!(s.app.viewer.is_none());
    s.shoot_after("clip-out", ms(25));
    s.shoot("clip-gone");

    // "Edit" takes it to the editor, the popup making way.
    s.send(Message::View(ViewMsg::OpenWith(clip.clone(), Pane::Play)));
    s.shoot("edit-before");
    s.send(Message::OpenInEditor(clip));
    assert!(s.app.viewer.is_none() && s.app.tab == Tab::Editor);
    s.shoot_after("edit-leaving", ms(20));

    // The Advanced section unfolding, at the foot of the page.
    s.send(Message::SelectTab(Tab::Settings));
    s.shoot("advanced-shut");
    s.to(mid);
    let down = mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -4000.0 } };
    s.event(mid, down);
    s.app.now = Instant::now();
    s.send(Message::ToggleDrawer(Drawer::General));
    s.shoot_after("advanced-half", ms(20));
    s.shoot("advanced");
    s.event(mid, down);
    s.shoot("advanced-open");
    s.app.now = Instant::now();
    s.send(Message::ToggleDrawer(Drawer::General));
    s.shoot_after("advanced-closing", ms(20));
}

/// Every setting can be found: going to it opens its page, its Advanced if
/// it is in there, and scrolls to where it is lit up.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_find() {
    use crate::app::{SettingsPage, Tab};
    use crate::find::{Place, INDEX, PAGE, SPOT};
    use iced::advanced::widget::{operation, Id, Operation};
    use iced::{Rectangle, Vector};
    use std::sync::{Arc, Mutex};
    type Seen = Arc<Mutex<(Option<(Rectangle, Vector)>, Vec<Rectangle>)>>;
    struct Look(Seen);
    impl Operation for Look {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }
        fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, _: Rectangle, by: Vector, _: &mut dyn operation::Scrollable) {
            if id == Some(&Id::new(PAGE)) {
                self.0.lock().unwrap().0 = Some((bounds, by));
            }
        }
        fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
            if id == Some(&Id::new(SPOT)) {
                self.0.lock().unwrap().1.push(bounds);
            }
        }
    }
    for (w, h) in [(1280.0, 820.0), (1920.0, 1080.0)] {
        let mut s = Stage::new(Size::new(w, h));
        s.send(Message::WizardClose);
        let mut wrong = Vec::new();
        for (i, e) in INDEX.iter().enumerate() {
            s.app.drawers.clear();
            s.send(Message::SelectTab(Tab::Settings));
            s.send(Message::SettingsGo(i));
            let seen = Seen::default();
            s.operate(Box::new(Look(seen.clone())));
            let seen = seen.lock().unwrap();
            let there = match (seen.0, seen.1.as_slice()) {
                (Some((page, by)), [spot]) => spot.y - by.y >= page.y - 1.0 && spot.y - by.y + spot.height.min(60.0) <= page.y + page.height + 1.0,
                _ => false,
            };
            if !there {
                wrong.push(format!("{} in {}: {:?}", e.label, e.place.label(), *seen));
            }
        }
        assert!(wrong.is_empty(), "{w}: {wrong:#?}");
        let size = format!("{w}x{h}");
        s.send(Message::SelectTab(Tab::Settings));
        s.send(Message::SelectSettings(SettingsPage::General));
        s.app.drawers.clear();
        s.shoot(&format!("found-none-{size}"));
        for c in ["m", "mi", "mic"] {
            s.send(Message::SettingsSearch(c.into()));
        }
        s.shoot(&format!("found-{size}"));
        s.send(Message::SettingsSearch("zebra".into()));
        s.shoot(&format!("found-nothing-{size}"));
        s.send(Message::SelectSettings(SettingsPage::Overlay));
        s.shoot(&format!("found-overlay-page-{size}"));
        s.send(Message::SettingsSearch("spill".into()));
        s.send(Message::SettingsFirst);
        assert!(s.app.settings_search.is_empty() && s.app.settings_page == SettingsPage::Capture);
        s.app.now = Instant::now();
        s.send(Message::Frame(Instant::now() + Duration::from_millis(600)));
        // (The menu's highlight comes back in its own time.)
        s.shoot(&format!("found-lit-{size}"));
        std::thread::sleep(Duration::from_millis(400));
        s.shoot(&format!("found-lit-{size}"));
        s.send(Message::Frame(Instant::now() + Duration::from_secs(5)));
        assert_eq!(s.app.skin.spot.1, 0.0, "and goes out");
        s.send(Message::SettingsGo(INDEX.iter().position(|e| e.place == Place::Audio && e.advanced).unwrap()));
        assert_eq!(s.app.tab, Tab::Audio);
        s.send(Message::Frame(Instant::now() + Duration::from_millis(600)));
        s.shoot(&format!("found-audio-{size}"));
    }
}

/// Setup: every step with its Advanced, and a quality of one's own.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_setup() {
    use crate::app::{Drawer, QualityDraft};
    use cinder_core::preset::Preset;
    let mut s = Stage::new(Size::new(1280.0, 860.0));
    for step in 0..crate::views::wizard::STEPS {
        s.send(Message::WizardStep(step));
        s.app.toasts.clear();
        assert!(!s.app.drawer_open(Drawer::Setup));
        s.shoot(&format!("step-{step}"));
        if (2..=8).contains(&step) && step != 7 {
            s.send(Message::ToggleDrawer(Drawer::Setup));
            s.shoot(&format!("step-{step}-advanced"));
        }
    }
    s.send(Message::WizardStep(3));
    let was = s.app.config.capture.profile();
    s.app.now = Instant::now();
    s.send(Message::OwnQuality);
    s.shoot_after("own-half", Duration::from_millis(40));
    s.shoot("own");
    assert_eq!((s.app.config.capture.preset, s.app.config.capture.profile()), (Preset::Custom, was.clone()), "from the preset it was on");
    // Dragging changes only what is shown; letting go changes the quality.
    let d = QualityDraft { width: 2560, height: 1440, fps: 144, kbps: 50_000 };
    s.app.quality_draft = Some(d);
    s.shoot("own-dragging");
    assert_eq!(s.app.config.capture.profile(), was);
    s.send(Message::QualityDone(None));
    let now = s.app.config.capture.profile();
    assert_eq!((QualityDraft::of(&now), now.max_bitrate_kbps, now.codec), (d, 75_000, was.codec));
    // One that isn't let go of (the wheel, keys) is taken a moment later.
    s.send(Message::QualityDraft(QualityDraft { fps: 120, ..d }));
    assert_eq!(s.app.config.capture.profile().fps, 120);
    // By hand, on the slider itself.
    s.shoot("own-set");
    // Another preset folds them away.
    s.send(crate::app::edit(|c| c.capture.preset = Preset::Light720p60));
    assert!(!s.app.drawer_open(Drawer::Quality));
    s.send(Message::OwnQuality);
    assert_eq!(s.app.config.capture.profile().height, 1440, "one's own values are kept");
}

/// Picking several captures, and changing them all.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_select() {
    use crate::app::{BulkKind, LibraryLayout, Tab};
    use crate::views::menu::MenuTarget;
    let ms = Duration::from_millis;
    let clip = library_with_clip();
    for n in 0..5 {
        std::fs::copy(&clip, clip.with_file_name(format!("round {n}.mkv"))).unwrap();
    }
    let mut s = Stage::new(Size::new(1440.0, 900.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.send(Message::NewFolderDraft(Some("Best of".into())));
    s.send(Message::CreateFolder);
    s.send(Message::SelectTab(Tab::Clips));
    s.app.toasts.clear();
    s.shoot("select-none");
    let all: Vec<PathBuf> = s.app.visible_items().iter().map(|i| i.path.clone()).collect();
    assert_eq!(all.len(), 6);

    // The button, then clicks pick rather than open.
    s.send(Message::Picking(true));
    s.shoot_after("select-half", ms(110));
    s.shoot("select-start");
    s.click(Point::new(400.0, 260.0));
    s.click(Point::new(800.0, 260.0));
    assert_eq!((s.app.marked.len(), s.app.viewer.is_none()), (2, true));
    s.shoot("select-two");
    s.click(Point::new(400.0, 260.0));
    assert_eq!(s.app.marked.len(), 1);
    // Shift takes the run.
    s.app.mods = iced::keyboard::Modifiers::SHIFT;
    s.send(Message::Mark(all[3].clone()));
    s.app.mods = Default::default();
    assert!(s.app.marked.len() >= 3, "{}", s.app.marked.len());
    let picked = s.app.marked.len();

    // Its menu, over one of them.
    s.send(Message::OpenMenu(MenuTarget::LibraryItem(all[3].clone()), Point::new(700.0, 200.0)));
    s.shoot("select-menu");
    s.send(Message::CloseMenu);

    // Tags: one there on some, one new.
    s.send(Message::BulkOpen(BulkKind::Tags, vec![all[3].clone()]));
    s.send(Message::BulkInput("Clutch".into()));
    s.send(Message::BulkSave);
    let list: Vec<PathBuf> = s.app.marked.iter().cloned().collect();
    s.send(Message::BulkOpen(BulkKind::Tags, list.clone()));
    s.send(Message::BulkInput("funny, ace".into()));
    s.send(Message::BulkAdd);
    s.app.toasts.clear();
    s.shoot("select-tags");
    s.send(Message::BulkTag("clutch".into()));
    s.send(Message::BulkSave);
    let tags = |s: &Stage| s.app.library.iter().filter(|i| i.tags.len() == 3).count();
    assert_eq!(tags(&s), picked);
    s.send(Message::RefreshLibrary);
    assert_eq!(tags(&s), picked, "written down");
    s.send(Message::BulkOpen(BulkKind::Tags, list.clone()));
    s.send(Message::BulkTag("Ace".into()));
    s.send(Message::BulkSave);
    assert_eq!((tags(&s), s.app.marked.len()), (0, picked), "off again, and still picked");
    s.send(Message::BulkOpen(BulkKind::Game, list));
    s.send(Message::BulkInput("Apex Legends".into()));
    s.app.toasts.clear();
    s.shoot("select-game");
    s.send(Message::BulkSave);
    assert_eq!(s.app.library.iter().filter(|i| i.game == "Apex Legends").count(), picked);
    s.app.toasts.clear();
    s.send(Message::SetLibraryLayout(LibraryLayout::List));
    s.shoot("select-list");
    s.send(Message::SetLibraryLayout(LibraryLayout::Grid));
    s.shoot("select-grid");

    // Escape ends it, the bar still saying what it was about.
    s.key_named(iced::keyboard::key::Named::Escape);
    s.shoot_after("select-leaving", ms(110));
    assert!(!s.app.selecting() && s.app.marks_shown.len() == picked);
    s.shoot("select-gone");
    // The tick on a picture picks without "Select".
    s.to(Point::new(400.0, 260.0));
    s.click(Point::new(287.0, 284.0));
    s.shoot("select-tick");
    assert_eq!(s.app.marked.len(), 1);
    s.send(Message::ClearMarks);

    // The bar where there is less room.
    s.send(Message::Mark(all[1].clone()));
    s.size = Size::new(900.0, 640.0);
    s.send(Message::WindowResized(s.size));
    s.shoot("select-small");
    s.size = Size::new(1440.0, 900.0);
    s.send(Message::WindowResized(s.size));
    s.send(Message::ClearMarks);

    // One goes: the others glide over.
    s.shoot("glide-before");
    s.app.library.retain(|i| i.path != all[0]);
    s.shoot_moving("glide-half", ms(70));
    s.shoot("glide-after");
}

/// The switches beside the shortcuts slide, like all others.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_shortcuts() {
    use crate::app::{Drawer, KeyTarget, SettingsPage, Tab};
    use cinder_core::ipc::Action;
    let mut s = Stage::new(Size::new(1280.0, 820.0));
    s.send(Message::WizardClose);
    s.app.toasts.clear();
    s.send(Message::SelectTab(Tab::Settings));
    s.send(Message::SelectSettings(SettingsPage::Hotkeys));
    for (name, action) in [("clip", Action::SaveClip), ("mic", Action::ToggleMic)] {
        s.shoot(&format!("key-{name}-on"));
        for on in [false, true] {
            // (Not through `send`, which waits for all that follows.)
            let flip = KeyTarget::Action(action);
            let _ = s.app.update(crate::app::edit(move |c| flip.set_on(c, on)));
            s.shoot_after(&format!("key-{name}-to-{on}-half"), Duration::from_millis(60));
            s.shoot(&format!("key-{name}-to-{on}"));
            assert_eq!(s.app.drawer_open(Drawer::key_off(action).unwrap()), !on);
        }
    }
}

/// A card glides to its new height when a row in it comes or goes.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_settle() {
    use crate::app::{Drawer, Tab};
    let mut s = Stage::new(Size::new(1280.0, 900.0));
    s.send(Message::WizardClose);
    s.app.toasts.clear();
    s.send(Message::SelectTab(Tab::Audio));
    s.app.set_drawer(Drawer::Audio, true);
    s.shoot("settle-before");
    s.app.config.audio.app_tracks_enabled = true;
    s.app.config.audio.app_tracks = vec!["discord".into(), "spotify".into()];
    s.app.status.audio_pending = true;
    s.shoot_moving("settle-half", Duration::from_millis(60));
    s.shoot("settle-after");
}

/// Clear asks, empties the timeline and leaves the clips to add.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_clear() {
    use crate::app::Tab;
    use crate::editor::EdMsg;
    let clip = library_with_clip();
    let mut s = Stage::new(Size::new(1280.0, 860.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.send(Message::SelectTab(Tab::Editor));
    s.send(Message::AskClearEdit);
    assert!(s.app.confirm.is_none(), "nothing to clear");
    s.send(Message::Ed(EdMsg::Add(clip.clone())));
    s.send(Message::Ed(EdMsg::Add(clip.clone())));
    s.app.toasts.clear();
    s.shoot("clear-before");
    s.send(Message::AskClearEdit);
    s.shoot("clear-asks");
    s.send(Message::CancelConfirm);
    assert_eq!(s.app.editor.timeline.clips.len(), 2);
    s.send(Message::AskClearEdit);
    s.send(Message::ClearEdit);
    s.shoot_after("clear-half", Duration::from_millis(70));
    s.shoot("clear-after");
    assert!(s.app.confirm.is_none() && s.app.editor.timeline.is_empty() && clip.exists());
    s.send(Message::Ed(EdMsg::Undo));
    assert_eq!(s.app.editor.timeline.clips.len(), 2);
}

/// Leaving out something that was taken for a game.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_exclude() {
    use crate::app::{PickerTarget, SettingsPage, Tab};
    use crate::views::menu::MenuTarget;
    let mut s = Stage::new(Size::new(1440.0, 900.0));
    s.send(Message::WizardClose);
    s.app.toasts.clear();
    s.app.status.game = Some("Wallpaper Engine".into());
    s.shoot("game-home");
    // Right-click its name on Home.
    let at = Point::new(850.0, 380.0);
    let find = (240..860).step_by(6).flat_map(|y| (260..1400).step_by(20).map(move |x| Point::new(x as f32, y as f32))).find(|p| {
        s.to(*p);
        s.event(*p, mouse::Event::ButtonPressed(mouse::Button::Right));
        s.app.menu.is_some()
    });
    println!("right-clicked at {find:?} (guess {at:?})");
    assert_eq!(s.app.menu.as_ref().unwrap().target, MenuTarget::Game("Wallpaper Engine".into()));
    s.shoot("game-menu");
    s.send(Message::CloseMenu);
    s.send(Message::ExcludeGame("Wallpaper Engine".into(), "Wallpaper Engine".into()));
    assert!(s.app.config.games.excludes("wallpaper engine"));
    s.shoot("game-excluded");
    s.app.toasts.clear();
    s.send(Message::SelectTab(Tab::Settings));
    s.send(Message::SelectSettings(SettingsPage::Games));
    s.shoot("game-settings");
    // Adding it as a game takes it back.
    s.send(Message::AddGameRule("Wallpaper Engine".into(), "wallpaper64.exe".into()));
    assert!(s.app.config.games.excluded.is_empty() && s.app.config.games.rules.len() == 1);
    s.send(Message::PickedApp(PickerTarget::Excluded, "Wallpaper Engine".into(), "wallpaper64.exe".into()));
    assert!(PickerTarget::Excluded.contains(&s.app.config, "wallpaper64.exe"));
    s.shoot("game-rule-off");
    s.send(Message::Unlist(PickerTarget::Excluded, "wallpaper64.exe".into()));
    assert!(s.app.config.games.excluded.is_empty());
}

/// Pages that scroll, at three window sizes: nothing under the scrollbar.
/// A test for each, so they can be drawn side by side.
fn pages_at(w: f32, h: f32) {
    use crate::app::{LibraryLayout, Tab};
    use crate::editor::EdMsg;
    use crate::viewer::{Pane, ViewMsg};
    let clip = library_with_clip();
    for i in 0..11 {
        std::fs::copy(&clip, clip.with_file_name(format!("clip-{i}.mkv"))).unwrap();
    }
    let mut s = Stage::new(Size::new(w, h));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    let shoot = |s: &mut Stage, name: &str| {
        s.app.toasts.clear();
        // Over the page, where the scrollbar shows.
        s.to(Point::new(w * 0.6, h * 0.6));
        s.shoot(&format!("{name}-{w}x{h}"));
    };
    for (tab, name) in [(Tab::Home, "home"), (Tab::Clips, "clips"), (Tab::About, "about"), (Tab::Audio, "audio")] {
        s.send(Message::SelectTab(tab));
        shoot(&mut s, name);
    }
    s.send(Message::SelectTab(Tab::Clips));
    s.send(Message::SetLibraryLayout(LibraryLayout::List));
    shoot(&mut s, "list");
    s.send(Message::Ed(EdMsg::Add(clip.clone())));
    shoot(&mut s, "editor");
    s.send(Message::Ed(EdMsg::Clear));
    s.send(Message::View(ViewMsg::OpenWith(clip.clone(), Pane::Trim)));
    shoot(&mut s, "popup");
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_pages_wide() {
    pages_at(1920.0, 1080.0);
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_pages_widest() {
    pages_at(2560.0, 1440.0);
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_pages_usual() {
    pages_at(1280.0, 820.0);
}

#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_pages_small() {
    pages_at(900.0, 640.0);
}

/// Quick trim over the clip and back, and renames while it is being edited.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_trim_and_rename() {
    use crate::editor::EdMsg;
    use crate::viewer::{Pane, ViewMsg};
    let clip = library_with_clip();
    let was = std::fs::read(&clip).unwrap();
    let mut s = Stage::new(Size::new(1280.0, 860.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.app.toasts.clear();
    s.send(Message::View(ViewMsg::OpenWith(clip.clone(), Pane::Trim)));
    s.send(Message::View(ViewMsg::TrimRange(1.0, 3.0)));
    s.shoot("trim-pane");
    s.send(Message::View(ViewMsg::TrimSave(true)));
    assert_ne!(std::fs::read(&clip).unwrap(), was, "trimmed");
    assert!(s.app.toasts.iter().any(|t| t.undo), "with a way back");
    s.shoot("trim-replaced");
    s.send(Message::UndoTrash);
    assert_eq!(std::fs::read(&clip).unwrap(), was, "the whole clip is back");
    assert_eq!(std::fs::read_dir(clip.parent().unwrap()).unwrap().count(), 1, "and nothing is left beside it");

    // On the timeline it is not trimmed away under the edit.
    s.send(Message::View(ViewMsg::Close));
    s.send(Message::Ed(EdMsg::Add(clip.clone())));
    s.send(Message::Ed(EdMsg::Seek(2.0)));
    s.send(Message::Ed(EdMsg::Split));
    s.send(Message::View(ViewMsg::OpenWith(clip.clone(), Pane::Trim)));
    s.send(Message::View(ViewMsg::TrimRange(1.0, 3.0)));
    s.send(Message::View(ViewMsg::TrimSave(true)));
    assert_eq!(std::fs::read(&clip).unwrap(), was, "refused");
    s.shoot("trim-refused");

    // A rename goes through to the popup, the edit and its undo steps.
    s.send(Message::RenameDraft("Renamed".into()));
    s.send(Message::CommitRename);
    let new = clip.with_file_name("Renamed").with_extension(clip.extension().unwrap());
    assert!(new.exists() && !clip.exists());
    assert_eq!(s.app.viewer.as_ref().unwrap().path, new);
    assert_eq!(s.app.selected.as_ref(), Some(&new));
    let on = |s: &Stage| s.app.editor.timeline.clips.iter().map(|c| c.source.clone()).collect::<Vec<_>>();
    assert_eq!(on(&s), [new.clone(), new.clone()]);
    s.send(Message::RefreshLibrary);
    assert_eq!(on(&s).len(), 2, "still on the timeline");
    s.send(Message::Ed(EdMsg::Undo));
    assert_eq!(on(&s), [new], "and in its history");
    s.app.toasts.clear();
    s.shoot("renamed");
}

/// Saving an edit: as a new clip in a new folder, then over its clip, and
/// the original back again.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_save() {
    use crate::editor::{EdMsg, Place};
    use iced::keyboard::{key::Named, Key, Modifiers};
    let clip = library_with_clip();
    // Keys noted with it: W down from 1 to 5 s.
    let e = |t, down| cinder_core::overlay::KeyEvent { t, code: 17, down };
    cinder_core::overlay::KeyTrack { events: vec![e(1.0, true), e(5.0, false)] }.save(&clip).unwrap();
    let was = std::fs::read(&clip).unwrap();
    let mut s = Stage::new(Size::new(1440.0, 960.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.send(Message::OpenInEditor(clip.clone()));
    assert_eq!(s.app.editor.timeline.clips.len(), 1);
    s.send(Message::Ed(EdMsg::Seek(2.0)));
    s.key("s", Modifiers::empty());
    s.send(Message::KeyPressed(Key::Named(Named::Delete), Modifiers::empty()));
    let kept = s.app.editor.timeline.duration();
    s.app.toasts.clear();
    s.send(Message::Ed(EdMsg::Set(crate::editor::ExportSet::Blur(true))));
    s.send(Message::Ed(EdMsg::Select(None)));
    s.shoot("save-panel");
    s.send(Message::Ed(EdMsg::Set(crate::editor::ExportSet::Blur(false))));
    // Dragged narrower, the options are as wide as they go the next time.
    s.send(Message::Ed(EdMsg::PanelGrab));
    s.send(Message::Ed(EdMsg::PanelMove(900.0)));
    s.send(Message::Ed(EdMsg::PanelMove(1050.0)));
    s.send(Message::Ed(EdMsg::PanelRelease));
    let narrow = crate::views::editor::panel_width(&s.app);
    s.shoot("save-panel-narrow");
    s.send(Message::SelectTab(crate::app::Tab::Home));
    s.send(Message::SelectTab(crate::app::Tab::Editor));
    assert!(crate::views::editor::panel_width(&s.app) > narrow + 100.0);

    s.key("s", Modifiers::CTRL);
    s.shoot("save-new");
    s.send(Message::Ed(EdMsg::SavePlace(Place::Elsewhere)));
    s.shoot_after("save-turning", Duration::from_millis(60));
    s.shoot("save-elsewhere");
    s.send(Message::Ed(EdMsg::Preset(cinder_core::timeline::ExportPreset::Custom)));
    s.shoot("save-advanced");
    s.send(Message::Ed(EdMsg::Preset(cinder_core::timeline::ExportPreset::High)));
    s.send(Message::Ed(EdMsg::SaveFormat(cinder_core::config::Container::Mkv, false)));
    // (As if chosen in the desktop's dialog, without its ending.)
    let away = clip.parent().unwrap().parent().unwrap().join("away");
    s.send(Message::Ed(EdMsg::ExportTo(Ok(Some(clip.clone())))));
    assert!(s.app.editor.save.is_some(), "never over what it is made from");
    s.send(Message::Ed(EdMsg::SaveFormat(cinder_core::config::Container::Mp4, true)));
    s.send(Message::Ed(EdMsg::ExportTo(Ok(Some(away.clone())))));
    let away = away.with_extension("mov");
    assert!((cinder_engine::media::thumbs::info(&away).unwrap().duration - kept).abs() < 0.2);
    assert!(!s.app.library.iter().any(|i| i.path == away) && s.app.editor.export.is_none());
    s.app.toasts.clear();
    s.send(Message::Ed(EdMsg::SaveOpen));
    let taken = s.app.editor.save.as_ref().unwrap().name.clone();
    s.send(Message::Ed(EdMsg::SaveName(crate::library::file_name(&clip).rsplit_once('.').unwrap().0.into())));
    s.send(Message::Ed(EdMsg::Set(crate::editor::ExportSet::Container(cinder_core::config::Container::Mkv))));
    assert!(crate::editor::save_problem(&s.app).is_some(), "never over another clip by its name");
    s.send(Message::Ed(EdMsg::SaveName("Best / moment".into())));
    s.send(Message::Ed(EdMsg::SaveNewFolder(Some("Highlights".into()))));
    s.shoot("save-folder");
    s.send(Message::Ed(EdMsg::Export));
    assert_ne!(taken, "Best _ moment");
    let new = clip.with_file_name("Best _ moment.mkv");
    let item = s.app.library.iter().find(|i| i.path == new).expect("it is in the Library").clone();
    assert_eq!(item.folder.as_deref(), Some("Highlights"));
    assert!(s.app.folders.contains(&"Highlights".to_string()));
    assert_eq!(std::fs::read(&clip).unwrap(), was, "the original is untouched");
    assert!((cinder_engine::media::thumbs::info(&new).unwrap().duration - kept).abs() < 0.2);
    assert!(cinder_core::overlay::KeyTrack::load(&new).is_some(), "its keys came along");

    // Over the clip itself, starred and titled.
    s.send(Message::ToggleStar(clip.clone()));
    let steps = s.app.editor.timeline.clone();
    s.send(Message::Ed(EdMsg::SaveOpen));
    s.send(Message::Ed(EdMsg::SavePlace(Place::Over)));
    s.shoot("save-over");
    s.send(Message::Ed(EdMsg::Export));
    assert_ne!(std::fs::read(&clip).unwrap(), was);
    assert!((cinder_engine::media::thumbs::info(&clip).unwrap().duration - kept).abs() < 0.2);
    assert!(s.app.library.iter().any(|i| i.path == clip && i.starred), "still a favourite");
    assert!(s.app.toasts.iter().any(|t| t.undo));
    let tl = &s.app.editor.timeline;
    assert_eq!(tl.clips.len(), 1);
    assert!((tl.duration() - kept).abs() < 0.2, "the Editor goes on from the saved clip");
    assert!(!s.app.editor.can_undo());
    assert_eq!(tl.shown_lanes().len(), steps.shown_lanes().len(), "no mix beside its own tracks");
    let left: Vec<_> = std::fs::read_dir(clip.parent().unwrap()).unwrap().flatten().map(|f| f.file_name()).filter(|n| n.to_string_lossy().starts_with('.')).collect();
    assert!(left.is_empty(), "{left:?}");
    s.shoot("save-done");

    s.send(Message::UndoTrash);
    assert_eq!(std::fs::read(&clip).unwrap(), was, "Undo puts the original back");
    assert_eq!(s.app.editor.timeline.clips, steps.clips, "and the edit as it was");

    // Worked on after saving over it: Undo keeps that work and its clip.
    s.send(Message::Ed(EdMsg::SaveOpen));
    s.send(Message::Ed(EdMsg::SavePlace(Place::Over)));
    s.send(Message::Ed(EdMsg::Export));
    s.send(Message::Ed(EdMsg::Seek(1.0)));
    s.key("s", Modifiers::empty());
    s.send(Message::UndoTrash);
    assert_eq!(std::fs::read(&clip).unwrap(), was);
    let tl = &s.app.editor.timeline;
    assert_eq!(tl.clips.len(), 2, "the later cut is still there");
    assert!(tl.clips.iter().all(|c| c.source != clip && c.source.exists()));

    // The trash was emptied: Undo leaves the edit alone.
    s.send(Message::Ed(EdMsg::Clear));
    s.send(Message::Ed(EdMsg::Add(clip.clone())));
    s.send(Message::Ed(EdMsg::Set(crate::editor::ExportSet::Audio(Some(cinder_core::timeline::AudioMode::Mix)))));
    s.send(Message::Ed(EdMsg::SaveOpen));
    s.send(Message::Ed(EdMsg::SavePlace(Place::Over)));
    s.send(Message::Ed(EdMsg::Export));
    let edit = std::fs::read(&clip).unwrap();
    assert_ne!(edit, was);
    std::fs::remove_file(&s.app.last_trashed[0].file).unwrap();
    s.send(Message::UndoTrash);
    assert_eq!(std::fs::read(&clip).unwrap(), edit);

    // Two clips joined: nothing to overwrite.
    s.send(Message::Ed(EdMsg::Add(new)));
    assert!(crate::editor::over_target(&s.app).is_err());
    s.send(Message::Ed(EdMsg::SaveOpen));
    s.send(Message::Ed(EdMsg::SavePlace(Place::Over)));
    assert_eq!(s.app.editor.save.as_ref().unwrap().place, Place::Cinder);
    s.shoot("save-several");
}

/// The Editor and its Save popup in the smallest window.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_editor_small() {
    use crate::editor::EdMsg;
    let clip = library_with_clip();
    let mut s = Stage::new(Size::new(900.0, 640.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    s.send(Message::OpenInEditor(clip));
    s.app.toasts.clear();
    s.shoot("small-editor");
    s.send(Message::Ed(EdMsg::SaveOpen));
    s.send(Message::ToggleDrawer(crate::app::Drawer::Save));
    s.shoot("small-save");
    s.send(Message::Ed(EdMsg::SaveClose));
    s.send(Message::Ed(EdMsg::ToggleAddMenu));
    s.shoot_after("small-adding", Duration::from_millis(60));
}

/// Shortcuts turned off, and what is greyed out with them.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_keys_off() {
    use crate::app::{SettingsPage, Tab};
    use cinder_core::ipc::Action;
    library_with_clip();
    let mut s = Stage::new(Size::new(1440.0, 960.0));
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    for a in [Action::ToggleRecording, Action::ScreenshotRegion, Action::ToggleMic] {
        s.app.config.hotkeys.set_on(a, false);
    }
    s.app.toasts.clear();
    s.send(Message::SelectSettings(SettingsPage::Hotkeys));
    s.send(Message::SelectTab(Tab::Settings));
    s.shoot("off-settings");
    s.send(Message::SelectTab(Tab::Home));
    s.shoot("off-home");
    s.send(Message::SelectTab(Tab::Sessions));
    s.shoot("off-sessions");
}

/// Every icon has all its strokes at every scale, wherever it lands.
#[test]
#[ignore = "needs a graphics device"]
fn qa_screens_icons_whole() {
    use iced::widget::{pin, stack, svg};
    let mut s = Stage::new(Size::new(640.0, 360.0));
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons/ui");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|x| x == "svg")).collect();
    files.sort();
    let icons: Vec<svg::Handle> = files.iter().map(|f| svg::Handle::from_memory(std::fs::read(f).unwrap())).collect();
    let (cols, cell) = (16, 40.0);
    let size = Size::new(cols as f32 * cell, icons.len().div_ceil(cols) as f32 * cell);
    let theme = s.app.theme(iced::window::Id::unique());
    // How much of each icon is there.
    let mut ink = |crisp: bool, scale: f32, px: f32, shift: f32, save: Option<&str>| -> Vec<f64> {
        crate::widgets::set_scale(scale);
        let all = icons.iter().enumerate().map(|(i, h)| {
            let one: iced::Element<'_, Message> = if crisp { crate::widgets::artwork(h.clone(), px, px).tint(iced::Color::WHITE).into() } else { svg(h.clone()).width(px).height(px).style(|_, _| svg::Style { color: Some(iced::Color::WHITE) }).into() };
            pin(one).x((i % cols) as f32 * cell + 10.0 + shift).y((i / cols) as f32 * cell + 10.0 + shift).into()
        });
        let mut ui = UserInterface::build(stack(all), size, Cache::new(), &mut s.renderer);
        ui.draw(&mut s.renderer, &theme, &Style { text_color: iced::Color::WHITE }, mouse::Cursor::Unavailable);
        let (w, h) = ((size.width * scale) as u32, (size.height * scale) as u32);
        let img = image::RgbaImage::from_raw(w, h, s.renderer.screenshot(Size::new(w, h), scale, iced::Color::BLACK)).unwrap();
        if let Some(name) = save {
            img.save(s.out.join(name)).unwrap();
        }
        let mut sums = vec![0.0; icons.len()];
        for (x, y, p) in img.enumerate_pixels() {
            let i = (y as f32 / scale / cell) as usize * cols + (x as f32 / scale / cell) as usize;
            if let Some(v) = sums.get_mut(i) {
                *v += p[0] as f64;
            }
        }
        sums
    };
    let mut broken = [0, 0];
    for scale in [1.0, 1.0976, 1.2, 1.25, 1.5, 1.75, 2.0] {
        for px in [13.0, 16.0, 17.0, 18.0] {
            let whole = ink(true, scale, px, 0.0, None);
            for shift in [0.2, 0.5, 0.75] {
                for crisp in [false, true] {
                    let save = (scale == 1.0976 && px == 17.0 && shift == 0.5).then_some(if crisp { "icons-after.png" } else { "icons-before.png" });
                    for (i, (a, b)) in ink(crisp, scale, px, shift, save).iter().zip(&whole).enumerate() {
                        if (a / b - 1.0).abs() > 0.01 {
                            broken[crisp as usize] += 1;
                            if crisp {
                                eprintln!("{} at {px} x{scale} +{shift}: {:.2} of it", files[i].display(), a / b);
                            }
                        }
                    }
                }
            }
        }
    }
    crate::widgets::set_scale(1.0);
    eprintln!("differing: {} the old way, {} now", broken[0], broken[1]);
    assert!(broken[0] > 0, "this would notice");
    assert_eq!(broken[1], 0);
}

/// The pictures in the README, from the clips in `CINDER_QA_SHOW` (made-up
/// games: `Name_2026-12-20_10-08-34_clip.mkv`). Does nothing without it.
#[test]
#[ignore = "draws pictures to look at"]
fn qa_screens_readme() {
    use crate::app::Tab;
    use crate::editor::EdMsg;
    use crate::viewer::{Pane, ViewMsg};
    use cinder_core::timeline::TransitionKind;
    use cinder_engine::protocol::{Level, TrackLevels};
    use cinder_engine::Event as Engine;
    let Some(from) = std::env::var_os("CINDER_QA_SHOW") else { return };
    let dir = cinder_core::Config::default().storage.clips_dir;
    assert!(dir.starts_with(std::env::var_os("CINDER_QA_OUT").unwrap()), "{}", dir.display());
    std::fs::create_dir_all(&dir).unwrap();
    let mut clips: Vec<PathBuf> = std::fs::read_dir(from).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "mkv")).collect();
    clips.sort_by_key(|p| p.to_string_lossy().rsplit('/').next().unwrap().split_once('_').unwrap().1.to_owned());
    let count = clips.len();
    for (i, c) in clips.iter_mut().enumerate() {
        let to = dir.join(format!("{}.mkv", c.file_name().unwrap().to_string_lossy().split('_').next().unwrap()));
        std::fs::copy(&*c, &to).unwrap();
        // Saved over the last days, the last one a while ago.
        let ago = Duration::from_secs(60 * 24 + 3600 * 9 * (count - 1 - i) as u64);
        std::fs::File::options().write(true).open(&to).unwrap().set_modified(std::time::SystemTime::now() - ago).unwrap();
        *c = to;
    }
    let mut s = Stage::new(Size::new(1440.0, 900.0));
    s.scale = 1.5;
    s.send(Message::WizardClose);
    s.send(Message::RefreshLibrary);
    let about = [("Emberfall", "Last one standing", "clutch, ranked"), ("Hollow Pines", "The long way home", "co-op"), ("Neon Circuit", "Photo finish", "race, win"), ("Deep Orbit", "Ring run, no shields", "speedrun"), ("Skyward Isles", "Leap of faith", "funny"), ("Frostline", "Four in a row", "ace, ranked")];
    let path = |game: &str| clips.iter().find(|p| p.to_string_lossy().contains(game)).unwrap().clone();
    for (game, title, tags) in about {
        let t = s.app.change_meta(&[path(game)], |m| (m.game, m.title, m.tags) = (game.into(), title.into(), tags.into()));
        s.run(t);
    }
    let mut status = s.app.status.clone();
    (status.replay_enabled, status.buffer_full, status.capture) = (true, true, cinder_engine::protocol::CaptureState::Live);
    (status.buffered, status.buffer_target, status.buffer_bytes) = (Duration::from_secs(120), Duration::from_secs(120), 310 << 20);
    (status.resolution, status.fps, status.game) = ((2560, 1440), 60, Some("Emberfall".into()));
    status.backend = "PipeWire";
    status.audio_tracks = vec!["Master".into(), "Game".into(), "Mic".into(), "Discord".into(), "Spotify".into()];
    s.app.config.audio.app_tracks_enabled = true;
    s.app.config.audio.app_tracks = vec!["discord".into(), "spotify".into()];
    s.app.config.audio.mic_enabled = true;
    let shoot = |s: &mut Stage, name: &str| {
        s.send(Message::Engine(Engine::Status(status.clone())));
        s.send(Message::Engine(Engine::Levels(TrackLevels { tracks: [0.62, 0.55, 0.3, 0.24, 0.16].map(|p| Level { peak: p, rms: p * 0.55 }).to_vec(), mic_input: Level { peak: 0.3, rms: 0.16 } })));
        s.app.toasts.clear();
        s.app.inputs = Some(Ok(vec![]));
        // Once for the sharp stills to be asked for, and the meters to rise.
        s.shoot(name);
        for i in 0..30 {
            s.send(Message::Frame(s.app.now + Duration::from_millis(16 * i)));
        }
        s.app.toasts.clear();
        s.shoot(name);
    };
    for (tab, name) in [(Tab::Home, "home"), (Tab::Clips, "library"), (Tab::Audio, "audio")] {
        s.send(Message::SelectTab(tab));
        shoot(&mut s, name);
    }
    s.send(Message::SelectTab(Tab::Clips));
    for game in ["Neon Circuit", "Frostline", "Emberfall"] {
        s.send(Message::Mark(path(game)));
    }
    shoot(&mut s, "select");
    s.send(Message::ClearMarks);
    s.send(Message::View(ViewMsg::OpenWith(path("Neon Circuit"), Pane::Trim)));
    shoot(&mut s, "trim");
    s.send(Message::View(ViewMsg::Close));
    s.send(Message::SelectTab(Tab::Editor));
    let (tx, shown) = std::sync::mpsc::channel();
    let previewer = cinder_engine::media::player::Previewer::spawn(1080, 60.0, move |o| tx.send(o).is_ok());
    s.send(Message::Ed(EdMsg::PreviewerReady(crate::editor::PreviewerHandle(std::sync::Arc::new(previewer)))));
    for game in ["Emberfall", "Neon Circuit", "Frostline"] {
        s.send(Message::Ed(EdMsg::Add(path(game))));
    }
    s.app.editor.timeline.add_music(path("Deep Orbit"), 46.0, 3.0);
    let second = s.app.editor.timeline.clips[1].id;
    s.send(Message::Ed(EdMsg::TransitionKind(TransitionKind::Crossfade)));
    s.send(Message::Ed(EdMsg::AddTransition(second)));
    s.send(Message::Ed(EdMsg::Seek(24.0)));
    s.send(Message::Ed(EdMsg::AddText));
    for c in "PHOTO FINISH".chars() {
        s.send(Message::Ed(EdMsg::Typed(iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert(c)))));
    }
    while let Ok(o) = shown.recv_timeout(Duration::from_secs(2)) {
        s.send(Message::Ed(EdMsg::Preview(o)));
    }
    assert!(s.app.editor.frame.is_some(), "a picture in the viewer");
    shoot(&mut s, "editor");
}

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
        let mut s = Self { app, rt, renderer, cache: Some(Cache::new()), size, out };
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
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return,
            }
        }
    }

    /// Give the interface these events, with the cursor at `at`.
    #[allow(dead_code)]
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

    #[allow(dead_code)]
    pub fn click(&mut self, at: Point) {
        self.input(at, &[Event::Mouse(mouse::Event::CursorMoved { position: at })]);
        self.input(at, &[Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
        self.input(at, &[Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))]);
    }

    /// Let every animation finish, then draw the window to `name`.png.
    pub fn shoot(&mut self, name: &str) {
        self.app.now = Instant::now() + Duration::from_secs(3);
        let theme = self.app.theme(iced::window::Id::unique());
        let at = mouse::Cursor::Available(Point::new(-1.0, -1.0));
        let mut ui = UserInterface::build(self.app.view(iced::window::Id::unique()), self.size, self.cache.take().unwrap(), &mut self.renderer);
        let redraw = Event::Window(iced::window::Event::RedrawRequested(Instant::now() + Duration::from_secs(3)));
        let _ = ui.update(&[redraw], at, &mut self.renderer, &mut clipboard::Null, &mut Vec::new());
        ui.draw(&mut self.renderer, &theme, &Style { text_color: self.app.skin.text }, at);
        self.cache = Some(ui.into_cache());
        let size = Size::new(self.size.width as u32, self.size.height as u32);
        let px = self.renderer.screenshot(size, 1.0, self.app.skin.bg);
        image::RgbaImage::from_raw(size.width, size.height, px).unwrap().save(self.out.join(format!("{name}.png"))).unwrap();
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

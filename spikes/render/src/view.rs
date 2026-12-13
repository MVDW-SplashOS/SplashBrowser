//! The window and the web view widget.
//!
//! Widget tree:
//!   AdwApplicationWindow
//!     AdwToolbarView
//!       AdwHeaderBar [back] [forward] [reload] (URL entry)
//!       GtkOverlay  <- input controllers, size tracking
//!         GtkGraphicsOffload > GtkPicture   (page)
//!         GtkFixed > GtkPicture             (<select> popups etc.)

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib::translate::{FromGlib, IntoGlib};
use gtk::{gdk, glib};

use crate::egl::{Blitter, InPlane};
use crate::frames::{self, Stats};
use crate::keys;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrameMode {
    Cpu,
    Dmabuf,
}

pub struct ViewState {
    mode: FrameMode,
    browser: RefCell<Option<cef::Browser>>,
    size: Cell<(i32, i32)>,
    scale: Cell<f64>,
    root: gtk::Overlay,
    picture: gtk::Picture,
    popup_layer: gtk::Fixed,
    popup: gtk::Picture,
    window: adw::ApplicationWindow,
    url_entry: gtk::Entry,
    blitter: RefCell<Option<Blitter>>,
    planes: RefCell<Vec<InPlane>>,
    cpu_stats: RefCell<Stats>,
    dmabuf_stats: RefCell<Stats>,
    closing: Cell<bool>,
    /// Last pointer position; scroll events carry none.
    pointer: Cell<(f64, f64)>,
}

impl ViewState {
    pub fn dmabuf_mode(&self) -> bool {
        self.mode == FrameMode::Dmabuf
    }

    /// Drive CEF's frame production from the GDK frame clock (vsync).
    /// SPLASH_BEGIN_FRAME=gtk|cef, default gtk.
    pub fn external_begin_frame(&self) -> bool {
        std::env::var("SPLASH_BEGIN_FRAME").map_or(true, |v| v != "cef")
    }

    pub fn logical_size(&self) -> (i32, i32) {
        self.size.get()
    }

    pub fn scale(&self) -> f64 {
        self.scale.get()
    }

    fn host(&self) -> Option<cef::BrowserHost> {
        use cef::ImplBrowser;
        self.browser.borrow().as_ref().and_then(|b| b.host())
    }

    pub fn attach_browser(&self, browser: cef::Browser) {
        eprintln!("[spike] browser created, frame mode {:?}", self.mode);
        *self.browser.borrow_mut() = Some(browser);
        if let Some(host) = self.host() {
            use cef::ImplBrowserHost;
            host.was_resized();
            if self.root.has_focus() {
                host.set_focus(1);
            }
        }
    }

    pub fn browser_closed(&self) {
        self.browser.borrow_mut().take();
        if self.closing.get() {
            self.window.destroy();
        }
    }

    pub fn set_address(&self, url: &str) {
        if !self.url_entry.has_focus() {
            self.url_entry.set_text(url);
        }
    }

    pub fn set_title(&self, title: &str) {
        self.window.set_title(Some(title));
    }

    pub fn set_cursor(&self, name: &str) {
        self.root.set_cursor_from_name(Some(name));
    }

    pub fn popup_show(&self, show: bool) {
        self.popup.set_visible(show);
        if !show {
            self.popup.set_paintable(None::<&gdk::Paintable>);
        }
    }

    pub fn popup_move(&self, x: i32, y: i32, w: i32, h: i32) {
        self.popup_layer.move_(&self.popup, x as f64, y as f64);
        self.popup.set_size_request(w, h);
    }

    fn show_texture(&self, popup: bool, texture: &gdk::Texture) {
        if popup {
            self.popup.set_paintable(Some(texture));
        } else {
            self.picture.set_paintable(Some(texture));
        }
    }

    pub fn on_cpu_frame(&self, popup: bool, pixels: &[u8], width: i32, height: i32) {
        let start = Instant::now();
        let texture = frames::cpu_texture(pixels, width, height);
        self.show_texture(popup, &texture);
        self.cpu_stats.borrow_mut().frame(start.elapsed());
    }

    pub fn on_dmabuf_frame(&self, popup: bool, info: &cef::AcceleratedPaintInfo) {
        let start = Instant::now();
        let mut planes = self.planes.borrow_mut();
        let frame = frames::cef_frame(info, &mut planes);
        if self.dmabuf_stats.borrow().total == 0 {
            eprintln!("[spike] first CEF dmabuf: {frame:?}");
        }
        let mut blitter = self.blitter.borrow_mut();
        let Some(blitter) = blitter.as_mut() else { return };
        match blitter.copy(&self.root.display(), &frame) {
            Ok(Some((texture, _))) => {
                self.show_texture(popup, &texture);
                self.dmabuf_stats.borrow_mut().frame(start.elapsed());
            }
            Ok(None) => self.dmabuf_stats.borrow_mut().dropped(),
            Err(e) => eprintln!("[spike] dmabuf frame failed: {e}"),
        }
    }

    pub fn frames_shown(&self) -> u64 {
        self.cpu_stats.borrow().total + self.dmabuf_stats.borrow().total
    }

    // ---- input -----------------------------------------------------------

    fn mouse_event(&self, x: f64, y: f64, state: gdk::ModifierType) -> cef::MouseEvent {
        cef::MouseEvent { x: x as i32, y: y as i32, modifiers: keys::modifiers(state) }
    }

    fn send_key(&self, kind: cef::sys::cef_key_event_type_t, vk: i32, native: u32, ch: u16, state: gdk::ModifierType) {
        use cef::ImplBrowserHost;
        let Some(host) = self.host() else { return };
        let event = cef::KeyEvent {
            type_: cef::KeyEventType::from(kind),
            modifiers: keys::modifiers(state),
            windows_key_code: vk,
            native_key_code: native as i32,
            is_system_key: 0,
            character: ch,
            unmodified_character: ch,
            focus_on_editable_field: 0,
            ..Default::default()
        };
        host.send_key_event(Some(&event));
    }

    /// One key press as cefclient's GTK port sends it: RAWKEYDOWN, then CHAR.
    fn key_press(&self, keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) {
        use cef::sys::cef_key_event_type_t as K;
        let vk = self.windows_key_code(keyval, keycode);
        self.send_key(K::KEYEVENT_RAWKEYDOWN, vk, keycode, 0, state);
        let ch = keys::character(keyval);
        let shortcut = state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        if ch != 0 && !shortcut {
            self.send_key(K::KEYEVENT_CHAR, ch as i32, keycode, ch, state);
        }
    }

    fn key_release(&self, keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) {
        let vk = self.windows_key_code(keyval, keycode);
        self.send_key(cef::sys::cef_key_event_type_t::KEYEVENT_KEYUP, vk, keycode, 0, state);
    }

    fn windows_key_code(&self, keyval: gdk::Key, keycode: u32) -> i32 {
        // Prefer the unshifted keysym of the layout's first group, so that
        // Shift+1 is still VK_1.
        let base = self
            .root
            .display()
            .translate_key(keycode, gdk::ModifierType::empty(), 0)
            .map(|(key, ..)| key)
            .unwrap_or(keyval);
        match keys::windows_key_code(base.into_glib()) {
            0 => keys::windows_key_code(keyval.to_lower().into_glib()),
            vk => vk,
        }
    }

    fn type_text(&self, text: &str) {
        for c in text.chars() {
            // SAFETY: any u32 is a valid (possibly unknown) keysym.
            let keyval = unsafe { gdk::Key::from_glib(gdk::unicode_to_keyval(c as u32)) };
            self.key_press(keyval, 0, gdk::ModifierType::empty());
            self.key_release(keyval, 0, gdk::ModifierType::empty());
        }
    }

    fn click(&self, x: f64, y: f64) {
        use cef::ImplBrowserHost;
        let Some(host) = self.host() else { return };
        let left = cef::MouseButtonType::from(cef::sys::cef_mouse_button_type_t::MBT_LEFT);
        let ev = self.mouse_event(x, y, gdk::ModifierType::empty());
        host.send_mouse_move_event(Some(&ev), 0);
        host.send_mouse_click_event(Some(&ev), left.clone(), 0, 1);
        host.send_mouse_click_event(Some(&ev), left, 1, 1);
    }
}

fn choose_mode(display: &gdk::Display) -> (FrameMode, Option<Blitter>) {
    let wanted = std::env::var("SPLASH_FRAMES").unwrap_or_else(|_| "auto".into());
    if wanted == "cpu" {
        return (FrameMode::Cpu, None);
    }
    match Blitter::new(display) {
        Ok(blitter) => {
            // Ask CEF for shared textures; when its GPU process cannot share
            // buffers it falls back to OnPaint by itself, and both callbacks
            // are handled, so this is safe on any machine.
            eprintln!("[spike] GL renderer for blits: {}", blitter.renderer);
            (FrameMode::Dmabuf, Some(blitter))
        }
        Err(e) => {
            eprintln!("[spike] dmabuf path unavailable ({e}), using CPU frames");
            (FrameMode::Cpu, None)
        }
    }
}

pub fn build_window(app: &adw::Application, url: &str) {
    let back = gtk::Button::from_icon_name("go-previous-symbolic");
    let forward = gtk::Button::from_icon_name("go-next-symbolic");
    let reload = gtk::Button::from_icon_name("view-refresh-symbolic");
    let url_entry = gtk::Entry::builder().hexpand(true).max_width_chars(80).build();
    let header = adw::HeaderBar::new();
    header.pack_start(&back);
    header.pack_start(&forward);
    header.pack_start(&reload);
    header.set_title_widget(Some(&url_entry));

    let picture = gtk::Picture::builder()
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Fill)
        .hexpand(true)
        .vexpand(true)
        .build();
    let offload = gtk::GraphicsOffload::new(Some(&picture));
    offload.set_black_background(true);
    let popup = gtk::Picture::builder().can_shrink(true).content_fit(gtk::ContentFit::Fill).visible(false).build();
    let popup_layer = gtk::Fixed::new();
    popup_layer.put(&popup, 0.0, 0.0);
    popup_layer.set_can_target(false);
    let root = gtk::Overlay::builder().child(&offload).focusable(true).focus_on_click(true).build();
    root.add_overlay(&popup_layer);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&root));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("SplashBrowser render spike")
        .default_width(1280)
        .default_height(800)
        .content(&toolbar)
        .build();

    let (mode, blitter) = choose_mode(&WidgetExt::display(&window));
    let view = Rc::new(ViewState {
        mode,
        browser: RefCell::new(None),
        size: Cell::new((1280, 760)),
        scale: Cell::new(1.0),
        root: root.clone(),
        picture,
        popup_layer,
        popup,
        window: window.clone(),
        url_entry: url_entry.clone(),
        blitter: RefCell::new(blitter),
        planes: RefCell::new(Vec::new()),
        cpu_stats: RefCell::new(Stats::new("cpu frames")),
        dmabuf_stats: RefCell::new(Stats::new("dmabuf frames")),
        closing: Cell::new(false),
        pointer: Cell::new((0.0, 0.0)),
    });

    connect_navigation(&view, &back, &forward, &reload, &url_entry);
    connect_input(&view);
    track_size(&view);
    connect_close(&view);

    window.present();
    root.grab_focus();

    let url = url.to_owned();
    let v = view.clone();
    crate::cef_app::when_ready(move || crate::cef_app::create_browser(&v, &url));

    if let Ok(path) = std::env::var("SPLASH_SCREENSHOT") {
        schedule_screenshot(&view, path);
    }
    if std::env::var_os("SPLASH_INPUT_TEST").is_some() {
        schedule_input_test(&view);
    }
}

fn connect_navigation(view: &Rc<ViewState>, back: &gtk::Button, forward: &gtk::Button, reload: &gtk::Button, entry: &gtk::Entry) {
    use cef::{ImplBrowser, ImplFrame};
    let v = view.clone();
    back.connect_clicked(move |_| if let Some(b) = v.browser.borrow().as_ref() { b.go_back() });
    let v = view.clone();
    forward.connect_clicked(move |_| if let Some(b) = v.browser.borrow().as_ref() { b.go_forward() });
    let v = view.clone();
    reload.connect_clicked(move |_| if let Some(b) = v.browser.borrow().as_ref() { b.reload() });
    let v = view.clone();
    entry.connect_activate(move |entry| {
        let text = entry.text();
        let url = if text.contains("://") || text.starts_with("about:") { text.to_string() } else { format!("https://{text}") };
        if let Some(frame) = v.browser.borrow().as_ref().and_then(|b| b.main_frame()) {
            frame.load_url(Some(&url.as_str().into()));
        }
        v.root.grab_focus();
    });
}

fn connect_input(view: &Rc<ViewState>) {
    use cef::ImplBrowserHost;
    let root = &view.root;

    let motion = gtk::EventControllerMotion::new();
    let v = view.clone();
    motion.connect_motion(move |c, x, y| {
        v.pointer.set((x, y));
        if let Some(host) = v.host() {
            host.send_mouse_move_event(Some(&v.mouse_event(x, y, c.current_event_state())), 0);
        }
    });
    let v = view.clone();
    motion.connect_leave(move |c| {
        if let Some(host) = v.host() {
            let ev = v.mouse_event(-1.0, -1.0, c.current_event_state());
            host.send_mouse_move_event(Some(&ev), 1);
        }
    });
    root.add_controller(motion);

    let click = gtk::GestureClick::builder().button(0).build();
    let send_click = |v: &Rc<ViewState>, g: &gtk::GestureClick, n: i32, x: f64, y: f64, up: bool| {
        use cef::sys::cef_mouse_button_type_t as B;
        let button = match g.current_button() {
            2 => B::MBT_MIDDLE,
            3 => B::MBT_RIGHT,
            _ => B::MBT_LEFT,
        };
        if let Some(host) = v.host() {
            let ev = v.mouse_event(x, y, g.current_event_state());
            host.send_mouse_click_event(Some(&ev), cef::MouseButtonType::from(button), up as i32, n.clamp(1, 3));
        }
    };
    let v = view.clone();
    click.connect_pressed(move |g, n, x, y| {
        v.root.grab_focus();
        send_click(&v, g, n, x, y, false);
    });
    let v = view.clone();
    click.connect_released(move |g, n, x, y| send_click(&v, g, n, x, y, true));
    root.add_controller(click);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let v = view.clone();
    scroll.connect_scroll(move |c, dx, dy| {
        let Some(host) = v.host() else { return glib::Propagation::Proceed };
        // Wheel clicks become 100px steps, like Chromium on Linux; touchpads
        // already report pixels. CEF's positive delta scrolls up/left.
        let step = if c.unit() == gdk::ScrollUnit::Wheel { 100.0 } else { 1.0 };
        let (x, y) = v.pointer.get();
        let ev = v.mouse_event(x, y, c.current_event_state());
        host.send_mouse_wheel_event(Some(&ev), (-dx * step) as i32, (-dy * step) as i32);
        glib::Propagation::Stop
    });
    root.add_controller(scroll);

    let key = gtk::EventControllerKey::new();
    let v = view.clone();
    key.connect_key_pressed(move |_, keyval, keycode, state| {
        v.key_press(keyval, keycode, state);
        glib::Propagation::Stop
    });
    let v = view.clone();
    key.connect_key_released(move |_, keyval, keycode, state| v.key_release(keyval, keycode, state));
    root.add_controller(key);

    let focus = gtk::EventControllerFocus::new();
    let v = view.clone();
    focus.connect_enter(move |_| if let Some(h) = v.host() { h.set_focus(1) });
    let v = view.clone();
    focus.connect_leave(move |_| if let Some(h) = v.host() { h.set_focus(0) });
    root.add_controller(focus);
}

/// Once per GTK frame: asks CEF for a frame (external begin frame) and tells
/// it about size and scale changes.
fn track_size(view: &Rc<ViewState>) {
    use cef::ImplBrowserHost;
    let v = view.clone();
    let begin_frames = view.external_begin_frame();
    view.root.add_tick_callback(move |root, _| {
        if begin_frames {
            if let Some(host) = v.host() {
                host.send_external_begin_frame();
            }
        }
        let size = (root.width(), root.height());
        let scale = root.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale());
        if size.0 > 0 && size.1 > 0 && size != v.size.get() {
            v.size.set(size);
            if let Some(host) = v.host() {
                host.was_resized();
            }
        }
        if (scale - v.scale.get()).abs() > f64::EPSILON {
            v.scale.set(scale);
            if let Some(host) = v.host() {
                host.notify_screen_info_changed();
                host.was_resized();
            }
        }
        glib::ControlFlow::Continue
    });
}

fn connect_close(view: &Rc<ViewState>) {
    use cef::ImplBrowserHost;
    let v = view.clone();
    view.window.connect_close_request(move |_| {
        // Let CEF close the browser first; on_before_close destroys the window.
        if let Some(host) = v.host() {
            v.closing.set(true);
            host.close_browser(1);
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
}

/// Renders the window through GTK and saves a PNG, then closes.
fn schedule_screenshot(view: &Rc<ViewState>, path: String) {
    let delay = std::env::var("SPLASH_SCREENSHOT_DELAY").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
    let v = view.clone();
    // A WidgetPaintable of the toplevel itself renders nothing; use its
    // content. Created up front so it tracks the widget's rendered frames.
    let content = v.window.content().expect("window content");
    let paintable = gtk::WidgetPaintable::new(Some(&content));
    glib::timeout_add_local_once(Duration::from_secs(delay), move || {
        let paintable = paintable.current_image();
        let (w, h) = (content.width() as f64, content.height() as f64);
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, w, h);
        let node = snapshot.to_node();
        let renderer = v.window.native().and_then(|n| n.renderer());
        let saved = node
            .zip(renderer)
            .map(|(node, renderer)| renderer.render_texture(&node, None))
            .map(|texture| texture.save_to_png(&path));
        match saved {
            Some(Ok(())) => eprintln!("[spike] screenshot saved to {path} ({} frames shown)", v.frames_shown()),
            Some(Err(e)) => eprintln!("[spike] screenshot failed: {e}"),
            None => eprintln!("[spike] screenshot failed: nothing rendered"),
        }
        v.window.close();
    });
}

/// Clicks the test page's text field and types into it through the same
/// key path real keyboard events use (no compositor input injection needed).
fn schedule_input_test(view: &Rc<ViewState>) {
    let v = view.clone();
    let what = std::env::var("SPLASH_INPUT_TEST").unwrap_or_default();
    glib::timeout_add_local_once(Duration::from_secs(4), move || {
        if what == "select" {
            // Opens the <select> popup (drawn as a separate CEF popup layer).
            v.click(60.0, 130.0);
            eprintln!("[spike] input test: clicked <select>");
        } else {
            // test.html puts #field at the top-left of the page.
            v.click(120.0, 40.0);
            v.type_text("Hello from GTK!");
            eprintln!("[spike] input test: typed into #field");
        }
    });
}

//! CEF application and per-browser handlers.
//!
//! All handlers below run on the CEF UI thread, which is the GTK main thread
//! (see pump.rs), so they may hold `Rc` state and touch widgets directly.

use std::cell::{Cell, RefCell};
use std::rc::Rc as StdRc;

use cef::*;

use crate::view::ViewState;

thread_local! {
    static CONTEXT_READY: Cell<bool> = const { Cell::new(false) };
    static ON_READY: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` once the CEF browser context exists (immediately if it does).
pub fn when_ready(f: impl FnOnce() + 'static) {
    if CONTEXT_READY.get() {
        f();
    } else {
        ON_READY.with_borrow_mut(|v| v.push(Box::new(f)));
    }
}

fn context_initialized() {
    CONTEXT_READY.set(true);
    let pending = ON_READY.with_borrow_mut(std::mem::take);
    for f in pending {
        f();
    }
}

wrap_app! {
    struct SplashApp {}

    impl App {
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefStringUtf16>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(command_line) = command_line else { return };
            // Only the browser process (empty type) decides these.
            if process_type.is_some_and(|t| !t.to_string().is_empty()) {
                return;
            }
            let ozone = std::env::var("SPLASH_OZONE").unwrap_or_else(|_| "wayland".into());
            command_line.append_switch_with_value(
                Some(&"ozone-platform".into()),
                Some(&ozone.as_str().into()),
            );
            command_line.append_switch(Some(&"no-startup-window".into()));
            command_line.append_switch(Some(&"noerrdialogs".into()));
            command_line.append_switch(Some(&"use-mock-keychain".into()));
            if let Ok(flags) = std::env::var("SPLASH_CEF_FLAGS") {
                for flag in flags.split_whitespace() {
                    let flag = flag.trim_start_matches('-');
                    match flag.split_once('=') {
                        Some((name, value)) => command_line
                            .append_switch_with_value(Some(&name.into()), Some(&value.into())),
                        None => command_line.append_switch(Some(&flag.into())),
                    }
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(SplashBrowserProcessHandler::new())
        }
    }
}

wrap_browser_process_handler! {
    struct SplashBrowserProcessHandler {}

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            context_initialized();
        }

        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            crate::pump::request(delay_ms);
        }
    }
}

pub fn new_app() -> App {
    SplashApp::new()
}

pub fn initialize(args: &args::Args, app: &mut App) -> bool {
    let exe = std::env::current_exe().expect("current_exe");
    let cache = std::env::temp_dir().join("splash-render-spike");
    let mut settings = Settings {
        windowless_rendering_enabled: true as _,
        external_message_pump: true as _,
        no_sandbox: std::env::var_os("SPLASH_NO_SANDBOX").is_some() as _,
        browser_subprocess_path: exe.to_string_lossy().as_ref().into(),
        root_cache_path: cache.to_string_lossy().as_ref().into(),
        log_severity: LogSeverity::from(sys::cef_log_severity_t::LOGSEVERITY_WARNING),
        ..Default::default()
    };
    if let Some(dir) = std::env::var_os("CEF_PATH") {
        let dir = std::path::PathBuf::from(dir);
        settings.resources_dir_path = dir.to_string_lossy().as_ref().into();
        settings.locales_dir_path = dir.join("locales").to_string_lossy().as_ref().into();
    }
    cef::initialize(Some(args.as_main_args()), Some(&settings), Some(app), std::ptr::null_mut()) == 1
}

/// Creates the off-screen browser for `view`.
pub fn create_browser(view: &StdRc<ViewState>, url: &str) {
    let window_info = WindowInfo {
        windowless_rendering_enabled: true as _,
        shared_texture_enabled: view.dmabuf_mode() as _,
        // Frames are requested from GTK's frame clock (see view::track_size).
        external_begin_frame_enabled: view.external_begin_frame() as _,
        ..Default::default()
    };
    let browser_settings = BrowserSettings {
        windowless_frame_rate: 60,
        // Opaque white until the page paints; avoids transparent first frames.
        background_color: 0xffff_ffff,
        ..Default::default()
    };
    let mut client = SplashClient::new(
        SplashRenderHandler::new(view.clone()),
        SplashDisplayHandler::new(view.clone()),
        SplashLifeSpanHandler::new(view.clone()),
    );
    let browser = browser_host_create_browser_sync(
        Some(&window_info),
        Some(&mut client),
        Some(&url.into()),
        Some(&browser_settings),
        None,
        None,
    );
    if browser.is_none() {
        eprintln!("[spike] browser creation failed");
    }
}

wrap_client! {
    struct SplashClient {
        render: RenderHandler,
        display: DisplayHandler,
        life_span: LifeSpanHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
    }
}

wrap_render_handler! {
    struct SplashRenderHandler {
        view: StdRc<ViewState>,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let (w, h) = self.view.logical_size();
                rect.x = 0;
                rect.y = 0;
                rect.width = w.max(1);
                rect.height = h.max(1);
            }
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            let Some(info) = screen_info else { return 0 };
            let (w, h) = self.view.logical_size();
            info.device_scale_factor = self.view.scale() as f32;
            info.depth = 24;
            info.depth_per_component = 8;
            info.rect = Rect { x: 0, y: 0, width: w.max(1), height: h.max(1) };
            info.available_rect = info.rect.clone();
            1
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: ::std::os::raw::c_int) {
            self.view.popup_show(show != 0);
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let Some(rect) = rect {
                self.view.popup_move(rect.x, rect.y, rect.width, rect.height);
            }
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let len = width as usize * height as usize * 4;
            // SAFETY: CEF guarantees width*height*4 bytes of BGRA for this call.
            let pixels = unsafe { std::slice::from_raw_parts(buffer, len) };
            self.view.on_cpu_frame(is_popup(&type_), pixels, width, height);
        }

        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            info: Option<&AcceleratedPaintInfo>,
        ) {
            if let Some(info) = info {
                self.view.on_dmabuf_frame(is_popup(&type_), info);
            }
        }
    }
}

fn is_popup(type_: &PaintElementType) -> bool {
    *type_.as_ref() == sys::cef_paint_element_type_t::PET_POPUP
}

wrap_display_handler! {
    struct SplashDisplayHandler {
        view: StdRc<ViewState>,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            let is_main = frame.is_some_and(|f| f.is_main() == 1);
            if let (true, Some(url)) = (is_main, url) {
                self.view.set_address(&url.to_string());
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                self.view.set_title(&title.to_string());
            }
        }

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: ::std::os::raw::c_ulong,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> ::std::os::raw::c_int {
            use sys::cef_cursor_type_t as C;
            let name = match *type_.as_ref() {
                C::CT_HAND => "pointer",
                C::CT_IBEAM => "text",
                C::CT_CROSS => "crosshair",
                C::CT_WAIT => "wait",
                C::CT_PROGRESS => "progress",
                C::CT_HELP => "help",
                C::CT_MOVE => "move",
                C::CT_NOTALLOWED => "not-allowed",
                C::CT_EASTWESTRESIZE | C::CT_COLUMNRESIZE => "ew-resize",
                C::CT_NORTHSOUTHRESIZE | C::CT_ROWRESIZE => "ns-resize",
                C::CT_GRAB => "grab",
                C::CT_GRABBING => "grabbing",
                _ => "default",
            };
            self.view.set_cursor(name);
            1
        }
    }
}

wrap_life_span_handler! {
    struct SplashLifeSpanHandler {
        view: StdRc<ViewState>,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            // No windowed popups in an off-screen browser: open in place.
            if let (Some(browser), Some(url)) = (browser, target_url) {
                if let Some(frame) = browser.main_frame() {
                    frame.load_url(Some(url));
                }
            }
            1
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                self.view.attach_browser(browser.clone());
            }
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.view.browser_closed();
        }
    }
}

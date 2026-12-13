//! Browser process: CEF app, network filtering and the spike's drivers.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use adblock::Engine;
use cef::*;

/// Shared with Chromium's network (IO) thread.
pub struct Shared {
    pub engine: Option<Engine>,
    pub cosmetic_blob: Vec<u8>,
    pub resources_json: Vec<u8>,
    pub host_rules: Option<String>,
}

pub static SHARED: OnceLock<Shared> = OnceLock::new();

#[derive(Default)]
pub struct NetStats {
    pub checked: u64,
    pub check_ns: u128,
    pub blocked: Vec<(String, &'static str)>,
    pub redirected: Vec<(String, &'static str)>,
    pub rewritten: Vec<String>,
}

pub static NET: Mutex<NetStats> = Mutex::new(NetStats {
    checked: 0,
    check_ns: 0,
    blocked: Vec::new(),
    redirected: Vec::new(),
    rewritten: Vec::new(),
});

pub enum Mode {
    Test { pages: Vec<String> },
    Browse { url: String, settle_ms: i64 },
}

struct Driver {
    mode: Mode,
    next: usize,
    results: Vec<serde_json::Value>,
    browser: Option<Browser>,
    started: Instant,
}

thread_local! {
    static DRIVER: RefCell<Option<Driver>> = const { RefCell::new(None) };
    static OUTCOME: RefCell<Option<Vec<serde_json::Value>>> = const { RefCell::new(None) };
}

pub fn take_outcome() -> Option<Vec<serde_json::Value>> {
    OUTCOME.with_borrow_mut(Option::take)
}

wrap_app! {
    pub struct SplashApp {}

    impl App {
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefStringUtf16>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(command_line) = command_line else { return };
            if process_type.is_some_and(|t| !t.to_string().is_empty()) {
                return;
            }
            let switch = |name: &str, value: Option<&str>| match value {
                Some(v) => command_line.append_switch_with_value(Some(&name.into()), Some(&v.into())),
                None => command_line.append_switch(Some(&name.into())),
            };
            switch("ozone-platform", Some("headless"));
            switch("no-startup-window", None);
            switch("noerrdialogs", None);
            switch("use-mock-keychain", None);
            switch("mute-audio", None);
            if let Some(rules) = SHARED.get().and_then(|s| s.host_rules.as_deref()) {
                switch("host-resolver-rules", Some(rules));
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(SplashBrowserProcessHandler::new())
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(crate::renderer::new_handler())
        }
    }
}

wrap_browser_process_handler! {
    struct SplashBrowserProcessHandler {}

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            start_browser();
        }
    }
}

pub fn initialize(args: &args::Args, app: &mut App) -> bool {
    let exe = std::env::current_exe().expect("current_exe");
    let cache = std::env::temp_dir().join("splash-adblock-spike");
    let settings = Settings {
        windowless_rendering_enabled: true as _,
        no_sandbox: std::env::var_os("SPLASH_NO_SANDBOX").is_some() as _,
        browser_subprocess_path: exe.to_string_lossy().as_ref().into(),
        root_cache_path: cache.to_string_lossy().as_ref().into(),
        log_severity: LogSeverity::from(sys::cef_log_severity_t::LOGSEVERITY_ERROR),
        ..Default::default()
    };
    cef::initialize(Some(args.as_main_args()), Some(&settings), Some(app), std::ptr::null_mut()) == 1
}

pub fn set_mode(mode: Mode) {
    DRIVER.with_borrow_mut(|d| {
        *d = Some(Driver { mode, next: 0, results: vec![], browser: None, started: Instant::now() })
    });
}

fn first_url() -> String {
    DRIVER.with_borrow(|d| match &d.as_ref().unwrap().mode {
        Mode::Test { pages } => pages[0].clone(),
        Mode::Browse { url, .. } => url.clone(),
    })
}

fn start_browser() {
    let shared = SHARED.get().unwrap();
    // Every renderer process hosting this browser receives these blobs in
    // RenderProcessHandler::on_browser_created.
    let mut extra = dictionary_value_create().unwrap();
    if shared.engine.is_some() {
        let mut blob = binary_value_create(Some(&shared.cosmetic_blob));
        let mut res = binary_value_create(Some(&shared.resources_json));
        extra.set_binary(Some(&"cosmetic".into()), blob.as_mut());
        extra.set_binary(Some(&"resources".into()), res.as_mut());
    }
    let window_info = WindowInfo { windowless_rendering_enabled: true as _, ..Default::default() };
    let settings = BrowserSettings { windowless_frame_rate: 30, ..Default::default() };
    let mut client = SplashClient::new(
        SplashRenderHandler::new(),
        SplashDisplayHandler::new(),
        SplashRequestHandler::new(),
        SplashLoadHandler::new(),
        SplashLifeSpanHandler::new(),
    );
    let url = first_url();
    browser_host_create_browser(
        Some(&window_info),
        Some(&mut client),
        Some(&url.as_str().into()),
        Some(&settings),
        Some(&mut extra),
        None,
    );
    // Overall timeout.
    post_ui(90_000, || {
        eprintln!("[spike] timeout");
        finish();
    });
}

wrap_task! {
    struct Closure {
        f: Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>,
    }

    impl Task {
        fn execute(&self) {
            if let Some(f) = self.f.lock().unwrap().take() {
                f();
            }
        }
    }
}

fn post_ui(delay_ms: i64, f: impl FnOnce() + Send + 'static) {
    let mut task = Closure::new(Arc::new(Mutex::new(Some(Box::new(f)))));
    post_delayed_task(ThreadId::from(sys::cef_thread_id_t::TID_UI), Some(&mut task), delay_ms);
}

fn finish() {
    let results = DRIVER.with_borrow_mut(|d| {
        let d = d.as_mut().unwrap();
        if let Some(b) = d.browser.take() {
            if let Some(host) = b.host() {
                host.close_browser(1);
            }
        }
        std::mem::take(&mut d.results)
    });
    OUTCOME.with_borrow_mut(|o| {
        if o.is_none() {
            *o = Some(results)
        }
    });
    post_ui(300, quit_message_loop);
}

fn load_next() {
    let next = DRIVER.with_borrow_mut(|d| {
        let d = d.as_mut().unwrap();
        d.next += 1;
        match &d.mode {
            Mode::Test { pages } => pages.get(d.next).cloned(),
            Mode::Browse { .. } => None,
        }
    });
    match next {
        Some(url) => {
            let frame = DRIVER.with_borrow(|d| d.as_ref().unwrap().browser.as_ref().and_then(|b| b.main_frame()));
            if let Some(frame) = frame {
                frame.load_url(Some(&url.as_str().into()));
            }
        }
        None => finish(),
    }
}

fn on_result(json: &str) {
    let value: serde_json::Value = serde_json::from_str(json).unwrap_or(serde_json::Value::Null);
    DRIVER.with_borrow_mut(|d| d.as_mut().unwrap().results.push(value));
    load_next();
}

/// Browse mode: after the page settles, read the page state the filters
/// are meant to change.
const PROBE: &str = r#"(() => {
  const r = { url: location.href, title: document.title };
  const p = window.ytInitialPlayerResponse;
  if (location.hostname.endsWith('youtube.com')) {
    r.youtube = {
      playerResponse: !!p,
      adPlacements: !!(p && p.adPlacements && p.adPlacements.length),
      playerAds: !!(p && p.playerAds && p.playerAds.length),
      adSlots: !!(p && p.adSlots && p.adSlots.length),
      adElements: document.querySelectorAll('ytd-ad-slot-renderer, ytd-in-feed-ad-layout-renderer, ytd-promoted-sparkles-web-renderer, ytd-display-ad-renderer, #player-ads, .ytp-ad-module > *').length,
      visibleAdElements: [...document.querySelectorAll('ytd-ad-slot-renderer, ytd-in-feed-ad-layout-renderer, ytd-promoted-sparkles-web-renderer, ytd-display-ad-renderer, #player-ads')].filter(e => e.offsetParent !== null).length,
      visibleAdDetail: [...document.querySelectorAll('ytd-ad-slot-renderer, ytd-in-feed-ad-layout-renderer, ytd-promoted-sparkles-web-renderer, ytd-display-ad-renderer, #player-ads')].filter(e => e.offsetParent !== null).map(e => `${e.tagName.toLowerCase()}#${e.id} ${e.offsetWidth}x${e.offsetHeight} children=${e.children.length}`),
      adShowing: !!document.querySelector('.ad-showing'),
      video: !!document.querySelector('video'),
    };
  }
  r.adoptedSheets = document.adoptedStyleSheets.length;
  r.hiddenRules = document.adoptedStyleSheets.reduce((n, s) => n + s.cssRules.length, 0);
  console.log('SPLASH_RESULT ' + JSON.stringify(r));
})()"#;

fn compile_check_js(resources_json: &[u8]) -> String {
    let json = String::from_utf8_lossy(resources_json);
    format!(
        r#"(() => {{
  const R = {json};
  const bad = []; let n = 0;
  for (const r of R) {{
    const m = r.kind && r.kind.mime;
    if (m !== 'application/javascript' && m !== 'fn/javascript') continue;
    if (!r.name.endsWith('.js') && !r.name.endsWith('.fn')) continue;
    n++;
    try {{ new Function(new TextDecoder().decode(Uint8Array.from(atob(r.content), c => c.charCodeAt(0)))); }}
    catch (e) {{ bad.push(r.name + ': ' + e.message); }}
  }}
  console.log('SPLASH_RESULT ' + JSON.stringify({{ compileCheck: true, compiled: n, bad }}));
}})()"#
    )
}

wrap_client! {
    struct SplashClient {
        render: RenderHandler,
        display: DisplayHandler,
        request: RequestHandler,
        load: LoadHandler,
        life_span: LifeSpanHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn request_handler(&self) -> Option<RequestHandler> { Some(self.request.clone()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life_span.clone()) }
    }
}

wrap_render_handler! {
    struct SplashRenderHandler {}

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                *rect = Rect { x: 0, y: 0, width: 1280, height: 900 };
            }
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            _type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            _buffer: *const u8,
            _width: ::std::os::raw::c_int,
            _height: ::std::os::raw::c_int,
        ) {
        }
    }
}

wrap_display_handler! {
    struct SplashDisplayHandler {}

    impl DisplayHandler {
        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let Some(message) = message else { return 0 };
            let message = message.to_string();
            if let Some(json) = message.strip_prefix("SPLASH_RESULT ") {
                on_result(json);
                return 1;
            }
            if std::env::var_os("SPLASH_ADBLOCK_CONSOLE").is_some() {
                eprintln!("[console] {message}");
            }
            1
        }
    }
}

wrap_load_handler! {
    struct SplashLoadHandler {}

    impl LoadHandler {
        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            http_status_code: ::std::os::raw::c_int,
        ) {
            let Some(frame) = frame else { return };
            if frame.is_main() != 1 {
                return;
            }
            let url = CefString::from(&frame.url()).to_string();
            eprintln!("[spike] loaded {url} ({http_status_code})");
            if url.ends_with("/compile-check.html") {
                let js = compile_check_js(&SHARED.get().unwrap().resources_json);
                frame.execute_java_script(Some(&js.as_str().into()), None, 0);
                return;
            }
            let settle = DRIVER.with_borrow(|d| match d.as_ref().unwrap().mode {
                Mode::Browse { settle_ms, .. } => Some(settle_ms),
                Mode::Test { .. } => None,
            });
            if let Some(settle) = settle {
                let frame = frame.clone();
                let frame = Arc::new(Mutex::new(Some(frame)));
                // Frame is not Send in the type system, but the task runs on
                // this same (UI) thread.
                struct UiOnly(Arc<Mutex<Option<Frame>>>);
                unsafe impl Send for UiOnly {}
                let holder = UiOnly(frame);
                post_ui(settle, move || {
                    let holder = holder;
                    if let Some(f) = holder.0.lock().unwrap().take() {
                        f.execute_java_script(Some(&PROBE.into()), None, 0);
                    }
                });
            }
        }
    }
}

wrap_life_span_handler! {
    struct SplashLifeSpanHandler {}

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                let b = browser.clone();
                DRIVER.with_borrow_mut(|d| d.as_mut().unwrap().browser = Some(b));
            }
        }
    }
}

enum Decision {
    Block(&'static str),
    Redirect(String, &'static str),
    Rewrite(String),
}

fn decide(request: &Request, frame: Option<&Frame>, initiator: Option<&CefString>) -> Option<Decision> {
    let engine = SHARED.get()?.engine.as_ref()?;
    let rtype = request_type_of(request)?;
    let url = CefString::from(&request.url()).to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    // Party is decided by the document that made the request.
    let mut source = initiator.map(|s| s.to_string()).unwrap_or_default();
    if source.is_empty() || source == "null" {
        source = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
    }
    let method = CefString::from(&request.method()).to_string().to_ascii_lowercase();
    let req = adblock::request::Request::new(&url, &source, rtype, &method).ok()?;
    let t = Instant::now();
    let result = engine.check_network_request(&req);
    let ns = t.elapsed().as_nanos();
    let mut net = NET.lock().unwrap();
    net.checked += 1;
    net.check_ns += ns;
    if result.should_block() {
        if let Some(redirect) = result.redirect {
            if std::env::var_os("SPLASH_ADBLOCK_VERBOSE").is_some() {
                eprintln!("[net] redirect {url} -> {}", &redirect[..redirect.len().min(80)]);
            }
            net.redirected.push((url, rtype));
            return Some(Decision::Redirect(redirect, rtype));
        }
        net.blocked.push((url, rtype));
        return Some(Decision::Block(rtype));
    }
    if let Some(rewritten) = result.rewritten_url {
        net.rewritten.push(url);
        return Some(Decision::Rewrite(rewritten));
    }
    None
}

fn request_type_of(request: &Request) -> Option<&'static str> {
    let rt: sys::cef_resource_type_t = *request.resource_type().as_ref();
    crate::filters::request_type(rt)
}

wrap_request_handler! {
    struct SplashRequestHandler {}

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            let request = request?;
            match decide(request, frame.as_deref(), request_initiator)? {
                Decision::Block(_) => Some(SplashBlock::new(String::new())),
                Decision::Redirect(url, _) | Decision::Rewrite(url) => Some(SplashBlock::new(url)),
            }
        }
    }
}

// Empty `redirect` cancels the request. A `data:` redirect (an adblock
// redirect resource such as noop.js) is answered in-process, because Chromium
// refuses to redirect subresources to data: URLs. Anything else is a real
// redirect ($removeparam).
wrap_resource_request_handler! {
    struct SplashBlock {
        redirect: String,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            use sys::cef_return_value_t as RV;
            if self.redirect.is_empty() {
                return ReturnValue::from(RV::RV_CANCEL);
            }
            if !self.redirect.starts_with("data:") {
                if let Some(request) = request {
                    request.set_url(Some(&self.redirect.as_str().into()));
                }
            }
            ReturnValue::from(RV::RV_CONTINUE)
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let (mime, body) = parse_data_url(&self.redirect)?;
            Some(StubResponse::new(mime, Arc::new(body), Arc::new(Mutex::new(0))))
        }
    }
}

fn parse_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let (mime, is_b64) = match meta.strip_suffix(";base64") {
        Some(m) => (m, true),
        None => (meta, false),
    };
    let body = if is_b64 {
        base64::engine::general_purpose::STANDARD.decode(data).ok()?
    } else {
        data.as_bytes().to_vec()
    };
    Some((mime.to_string(), body))
}

wrap_resource_handler! {
    struct StubResponse {
        mime: String,
        body: Arc<Vec<u8>>,
        offset: Arc<Mutex<usize>>,
    }

    impl ResourceHandler {
        fn open(
            &self,
            _request: Option<&mut Request>,
            handle_request: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut Callback>,
        ) -> ::std::os::raw::c_int {
            if let Some(h) = handle_request {
                *h = 1;
            }
            1
        }

        fn response_headers(
            &self,
            response: Option<&mut Response>,
            response_length: Option<&mut i64>,
            _redirect_url: Option<&mut CefString>,
        ) {
            if let Some(response) = response {
                response.set_status(200);
                response.set_status_text(Some(&"OK".into()));
                response.set_mime_type(Some(&self.mime.as_str().into()));
                response.set_header_by_name(
                    Some(&"Access-Control-Allow-Origin".into()),
                    Some(&"*".into()),
                    1,
                );
            }
            if let Some(len) = response_length {
                *len = self.body.len() as i64;
            }
        }

        fn read(
            &self,
            data_out: *mut u8,
            bytes_to_read: ::std::os::raw::c_int,
            bytes_read: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut ResourceReadCallback>,
        ) -> ::std::os::raw::c_int {
            let mut offset = self.offset.lock().unwrap();
            let n = (self.body.len() - *offset).min(bytes_to_read.max(0) as usize);
            if n > 0 {
                // SAFETY: CEF provides `bytes_to_read` writable bytes at data_out.
                unsafe { std::ptr::copy_nonoverlapping(self.body[*offset..].as_ptr(), data_out, n) };
                *offset += n;
            }
            if let Some(read) = bytes_read {
                *read = n as _;
            }
            (n > 0) as _
        }
    }
}

pub fn net_summary() -> String {
    let net = NET.lock().unwrap();
    let mut hosts: BTreeMap<String, usize> = BTreeMap::new();
    for (url, _) in net.blocked.iter().chain(net.redirected.iter()) {
        let host = url.split('/').nth(2).unwrap_or("").to_string();
        *hosts.entry(host).or_default() += 1;
    }
    let mut top: Vec<_> = hosts.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1));
    let top: Vec<String> = top.iter().take(8).map(|(h, n)| format!("{h} {n}")).collect();
    format!(
        "{} requests checked ({:.1} us avg), {} blocked, {} redirected, {} rewritten; top: {}",
        net.checked,
        if net.checked > 0 { net.check_ns as f64 / net.checked as f64 / 1e3 } else { 0.0 },
        net.blocked.len(),
        net.redirected.len(),
        net.rewritten.len(),
        top.join(", ")
    )
}

pub fn elapsed() -> f64 {
    DRIVER.with_borrow(|d| d.as_ref().map(|d| d.started.elapsed().as_secs_f64()).unwrap_or(0.0))
}

//! CEF glue for content blocking (the filtering itself is splash-adblock).
//!
//! * Network: `RequestHandler::resource_request_handler` runs on Chromium's
//!   network thread for every request. Allowed requests get `None` (no
//!   per-request object); others get a handler that cancels, rewrites, or
//!   answers with a stub body.
//! * Cosmetic + scriptlets: `RenderProcessHandler::on_context_created` runs
//!   when a frame's script context is created, before the page's first
//!   script. Renderers get the cosmetic engine through each browser's
//!   creation info (`extra_info`), because the sandbox blocks file access.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cef::*;
use splash_adblock::{Cosmetic, Decision};

const KEY_COSMETIC: &str = "splash.adblock.cosmetic";
const KEY_RESOURCES: &str = "splash.adblock.resources";

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Turn content blocking on or off (the user's setting). Requests follow at
/// once; cosmetic filtering for browsers created after the change.
pub fn set_content_blocking(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

fn blocker() -> Option<&'static splash_adblock::Blocker> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    crate::runtime::shared()?.adblock.as_ref()
}

/// Creation info for a new browser: the renderer half of the blocker.
pub(crate) fn browser_extra_info() -> Option<DictionaryValue> {
    let blocker = blocker()?;
    let dict = dictionary_value_create()?;
    let mut cosmetic = binary_value_create(Some(blocker.cosmetic_blob()));
    let mut resources = binary_value_create(Some(blocker.resources_json()));
    dict.set_binary(Some(&KEY_COSMETIC.into()), cosmetic.as_mut());
    dict.set_binary(Some(&KEY_RESOURCES.into()), resources.as_mut());
    Some(dict)
}

/// Chromium resource type -> adblock request type. `None` = not filtered.
fn request_type(rt: sys::cef_resource_type_t) -> Option<&'static str> {
    use sys::cef_resource_type_t as R;
    Some(match rt {
        // Top-level navigations are the user's choice.
        R::RT_MAIN_FRAME => return None,
        R::RT_SUB_FRAME => "sub_frame",
        R::RT_STYLESHEET => "stylesheet",
        R::RT_SCRIPT | R::RT_WORKER | R::RT_SHARED_WORKER | R::RT_SERVICE_WORKER => "script",
        R::RT_IMAGE | R::RT_FAVICON => "image",
        R::RT_FONT_RESOURCE => "font",
        R::RT_OBJECT | R::RT_PLUGIN_RESOURCE => "object",
        R::RT_MEDIA => "media",
        R::RT_XHR => "xmlhttprequest",
        R::RT_PING => "ping",
        R::RT_CSP_REPORT => "csp_report",
        _ => "other",
    })
}

/// Called on the network thread.
pub(crate) fn request_handler(
    frame: Option<&Frame>,
    request: &Request,
    initiator: Option<&CefString>,
) -> Option<ResourceRequestHandler> {
    let blocker = blocker()?;
    let rtype = request_type(*request.resource_type().as_ref())?;
    let url = CefString::from(&request.url()).to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    // First/third party is decided by the document that made the request.
    let mut source = initiator.map(|s| s.to_string()).unwrap_or_default();
    if source.is_empty() || source == "null" {
        source = frame.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default();
    }
    let method = CefString::from(&request.method()).to_string().to_ascii_lowercase();
    let action = match blocker.check(&url, &source, rtype, &method) {
        Decision::Allow => return None,
        Decision::Block => Action::Block,
        Decision::Rewrite(to) => Action::Rewrite(to),
        Decision::Respond { mime, body } => Action::Respond(mime, Arc::new(body)),
    };
    log::debug!("adblock {rtype} {url}: {action:?}");
    Some(BlockedRequest::new(Arc::new(action)))
}

enum Action {
    Block,
    Rewrite(String),
    Respond(String, Arc<Vec<u8>>),
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Block => write!(f, "block"),
            Action::Rewrite(to) => write!(f, "rewrite to {to}"),
            Action::Respond(mime, body) => write!(f, "stub {mime} ({} bytes)", body.len()),
        }
    }
}

wrap_resource_request_handler! {
    struct BlockedRequest {
        action: Arc<Action>,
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
            match &*self.action {
                Action::Block => return ReturnValue::from(RV::RV_CANCEL),
                Action::Rewrite(to) => {
                    if let Some(request) = request {
                        request.set_url(Some(&to.as_str().into()));
                    }
                }
                Action::Respond(..) => {}
            }
            ReturnValue::from(RV::RV_CONTINUE)
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            match &*self.action {
                Action::Respond(mime, body) => {
                    Some(StubResponse::new(mime.clone(), body.clone(), Arc::new(Mutex::new(0))))
                }
                _ => None,
            }
        }
    }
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
                response.set_header_by_name(Some(&"Access-Control-Allow-Origin".into()), Some(&"*".into()), 1);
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

// ---- renderer process ------------------------------------------------------

static COSMETIC: OnceLock<Option<Cosmetic>> = OnceLock::new();

fn cosmetic() -> Option<&'static Cosmetic> {
    COSMETIC.get().and_then(Option::as_ref)
}

pub(crate) fn render_process_handler() -> RenderProcessHandler {
    SplashRenderProcessHandler::new()
}

fn binary(dict: &DictionaryValue, key: &str) -> Option<Vec<u8>> {
    let value = dict.binary(Some(&key.into()))?;
    let mut buf = vec![0u8; value.size()];
    value.data(Some(&mut buf), 0);
    Some(buf)
}

wrap_render_process_handler! {
    struct SplashRenderProcessHandler {}

    impl RenderProcessHandler {
        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> ::std::os::raw::c_int {
            match (frame, message) {
                (Some(frame), Some(message)) => (crate::query::on_renderer_message(frame, message)
                    || crate::store::on_renderer_message(frame, message)
                    || crate::pip::on_renderer_message(frame, message)) as _,
                _ => 0,
            }
        }

        fn on_browser_created(
            &self,
            _browser: Option<&mut Browser>,
            extra_info: Option<&mut DictionaryValue>,
        ) {
            let Some(info) = extra_info else { return };
            COSMETIC.get_or_init(|| {
                let (blob, resources) = (binary(info, KEY_COSMETIC)?, binary(info, KEY_RESOURCES)?);
                Cosmetic::from_blobs(&blob, &resources)
                    .inspect_err(|e| log::error!("renderer adblock: {e}"))
                    .ok()
            });
        }

        fn on_context_released(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _context: Option<&mut V8Context>,
        ) {
            if let Some(frame) = frame {
                crate::media::on_context_released(frame);
            }
        }

        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            let (Some(frame), Some(context)) = (frame, context) else { return };
            crate::store::on_context_created(frame, context);
            crate::media::on_context_created(frame, context);
            crate::pip::on_context_created(frame, context);
            let Some(cosmetic) = cosmetic() else { return };
            let url = CefString::from(&frame.url()).to_string();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return;
            }
            let page = cosmetic.page(&url);
            if !page.script.is_empty() {
                eval(context, &page.script, "splash-scriptlets");
            }
            let Some(bootstrap) = eval(context, splash_adblock::BOOTSTRAP_JS, "splash-cosmetic") else {
                return;
            };
            let mut handler = GenericQuery::new(Arc::new(page.exceptions));
            let query = v8_value_create_function(Some(&"query".into()), Some(&mut handler));
            let selectors = eval(context, &page.selectors_json, "splash-selectors");
            let generic = v8_value_create_bool(page.generic as _);
            bootstrap.execute_function(None, Some(&[query, selectors, generic]));
        }
    }
}

fn eval(context: &mut V8Context, code: &str, name: &str) -> Option<V8Value> {
    let (mut retval, mut exception) = (None, None);
    context.eval(Some(&code.into()), Some(&name.into()), 1, Some(&mut retval), Some(&mut exception));
    if let Some(e) = exception {
        log::warn!("{name}: {}", CefString::from(&e.message()));
    }
    retval
}

fn strings(value: Option<&V8Value>) -> Vec<String> {
    match value {
        Some(v) if v.is_array() == 1 => (0..v.array_length())
            .filter_map(|i| v.value_byindex(i))
            .map(|v| CefString::from(&v.string_value()).to_string())
            .collect(),
        _ => Vec::new(),
    }
}

// `query(classes, ids)` for cosmetic.js: generic hide selectors.
wrap_v8_handler! {
    struct GenericQuery {
        exceptions: Arc<HashSet<String>>,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let (Some(cosmetic), Some(args), Some(retval)) = (cosmetic(), arguments, retval) else {
                return 0;
            };
            let classes = strings(args.first().and_then(Option::as_ref));
            let ids = strings(args.get(1).and_then(Option::as_ref));
            let selectors = cosmetic.generic(&classes, &ids, &self.exceptions);
            let Some(array) = v8_value_create_array(selectors.len() as _) else { return 0 };
            for (i, sel) in selectors.iter().enumerate() {
                let mut s = v8_value_create_string(Some(&sel.as_str().into()));
                array.set_value_byindex(i as _, s.as_mut());
            }
            *retval = Some(array);
            1
        }
    }
}

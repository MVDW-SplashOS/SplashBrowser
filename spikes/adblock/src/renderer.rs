//! Renderer process: cosmetic filtering and scriptlets at document start.
//!
//! `on_context_created` runs synchronously when a frame's main-world script
//! context is created, before the page's first script, so scriptlets injected
//! here win the race uBO wins with `document_start` content scripts.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use adblock::Engine;
use cef::*;

static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
const BOOTSTRAP: &str = include_str!("cosmetic.js");

pub fn new_handler() -> RenderProcessHandler {
    SplashRenderProcessHandler::new()
}

fn engine() -> Option<&'static Engine> {
    ENGINE.get().and_then(|r| r.as_ref().ok())
}

fn binary(dict: &DictionaryValue, key: &str) -> Option<Vec<u8>> {
    let value = dict.binary(Some(&key.into()))?;
    let mut buf = vec![0u8; value.size()];
    value.data(Some(&mut buf), 0);
    Some(buf)
}

fn log(msg: &str) {
    eprintln!("[renderer {}] {msg}", std::process::id());
}

wrap_render_process_handler! {
    struct SplashRenderProcessHandler {}

    impl RenderProcessHandler {
        fn on_browser_created(
            &self,
            _browser: Option<&mut Browser>,
            extra_info: Option<&mut DictionaryValue>,
        ) {
            let Some(info) = extra_info else { return };
            ENGINE.get_or_init(|| {
                let t = Instant::now();
                let (Some(blob), Some(res)) = (binary(info, "cosmetic"), binary(info, "resources"))
                else {
                    return Err("no adblock data in creation info".into());
                };
                let engine = crate::filters::cosmetic_from_blobs(&blob, &res);
                log(&format!(
                    "cosmetic engine from {:.1} MB + {:.1} MB in {:.0} ms",
                    blob.len() as f64 / 1e6,
                    res.len() as f64 / 1e6,
                    t.elapsed().as_secs_f64() * 1e3
                ));
                engine
            });
            if let Some(Err(e)) = ENGINE.get() {
                log(e);
            }
        }

        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            let (Some(frame), Some(context), Some(engine)) = (frame, context, engine()) else {
                return;
            };
            let url = CefString::from(&frame.url()).to_string();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return;
            }
            let t = Instant::now();
            let res = engine.url_cosmetic_resources(&url);
            let lookup_us = t.elapsed().as_micros();

            let t = Instant::now();
            if !res.injected_script.is_empty() {
                // uBO's helpers read `scriptletGlobals`, which uBO's own
                // injection wrapper defines (Brave wraps the same way).
                let wrapped = format!(
                    "(function() {{ const scriptletGlobals = {{}};\n{}\n}})();",
                    res.injected_script
                );
                eval(context, &wrapped, "splash-scriptlets");
            }
            let selectors: Vec<&String> = res.hide_selectors.iter().collect();
            let css = serde_json::to_string(&selectors).unwrap();
            let Some(bootstrap) = eval(context, BOOTSTRAP, "splash-cosmetic") else { return };
            let handler = SplashQuery::new(Arc::new(res.exceptions.clone()));
            let mut handler = handler;
            let query = v8_value_create_function(Some(&"query".into()), Some(&mut handler));
            let css_value = eval(context, &css, "splash-css");
            let generic = v8_value_create_bool(!res.generichide as _);
            bootstrap.execute_function(None, Some(&[query, css_value, generic]));
            if std::env::var_os("SPLASH_ADBLOCK_DUMP").is_some() {
                let s = &res.injected_script;
                let tail = s.char_indices().rev().nth(600).map(|(i, _)| i).unwrap_or(0);
                log(&format!("scriptlet invocations: {}", &s[tail..]));
            }
            if std::env::var_os("SPLASH_ADBLOCK_VERBOSE").is_some() {
                log(&format!(
                    "{url}: lookup {lookup_us} us, inject {} us, {} selectors, {} B scriptlets",
                    t.elapsed().as_micros(),
                    selectors.len(),
                    res.injected_script.len()
                ));
            }
        }
    }
}

fn eval(context: &mut V8Context, code: &str, name: &str) -> Option<V8Value> {
    let mut retval = None;
    let mut exception = None;
    context.eval(
        Some(&code.into()),
        Some(&name.into()),
        1,
        Some(&mut retval),
        Some(&mut exception),
    );
    if let Some(e) = exception {
        log(&format!("{name}: {}", CefString::from(&e.message())));
    }
    retval
}

fn strings(value: Option<&V8Value>) -> Vec<String> {
    let Some(value) = value else { return vec![] };
    if value.is_array() != 1 {
        return vec![];
    }
    (0..value.array_length())
        .filter_map(|i| value.value_byindex(i))
        .map(|v| CefString::from(&v.string_value()).to_string())
        .collect()
}

wrap_v8_handler! {
    struct SplashQuery {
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
            let (Some(engine), Some(args), Some(retval)) = (engine(), arguments, retval) else {
                return 0;
            };
            let classes = strings(args.first().and_then(|a| a.as_ref()));
            let ids = strings(args.get(1).and_then(|a| a.as_ref()));
            let selectors = engine.hidden_class_id_selectors(&classes, &ids, &self.exceptions);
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

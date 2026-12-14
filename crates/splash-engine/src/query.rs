//! Asking a page for a value: the browser process sends JavaScript to the
//! renderer, which evaluates it in the frame and sends back the result as a
//! string. Used for the selection (copy) and an extension popup's size.
//!
//! Messages: `splash-eval` [id, code] to the renderer, `splash-eval-reply`
//! [id, ok, result] back. The renderer is the page's process: a reply is
//! data from the page, never trusted for more than the caller asked.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use cef::*;

const ASK: &str = "splash-eval";
const REPLY: &str = "splash-eval-reply";

type Callback = Box<dyn FnOnce(Option<String>)>;

thread_local! {
    static NEXT: Cell<i32> = const { Cell::new(1) };
    static PENDING: RefCell<HashMap<i32, Callback>> = RefCell::new(HashMap::new());
}

/// Evaluates `expression` in `frame`; `done` gets its value as a string, or
/// `None` when it threw. A frame that goes away before it answers never
/// calls `done`.
pub(crate) fn eval(frame: &Frame, expression: &str, done: impl FnOnce(Option<String>) + 'static) {
    let Some(mut message) = process_message_create(Some(&ASK.into())) else { return };
    let Some(args) = message.argument_list() else { return };
    let id = NEXT.get();
    NEXT.set(id.wrapping_add(1).max(1));
    args.set_int(0, id);
    args.set_string(1, Some(&expression.into()));
    PENDING.with_borrow_mut(|p| {
        // a page that never answers must not grow this without bound
        if p.len() > 256 {
            p.clear();
        }
        p.insert(id, Box::new(done));
    });
    frame.send_process_message(ProcessId::RENDERER, Some(&mut message));
}

/// Browser process: a reply from a renderer. True when it was one.
pub(crate) fn on_browser_message(message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != REPLY {
        return false;
    }
    let Some(args) = message.argument_list() else { return true };
    let id = args.int(0);
    let value = (args.bool(1) != 0).then(|| CefString::from(&args.string(2)).to_string());
    if let Some(done) = PENDING.with_borrow_mut(|p| p.remove(&id)) {
        done(value);
    }
    true
}

/// Renderer process: evaluates an `ASK` in `frame` and replies. True when
/// the message was one.
pub(crate) fn on_renderer_message(frame: &mut Frame, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != ASK {
        return false;
    }
    let Some(args) = message.argument_list() else { return true };
    let id = args.int(0);
    let code = CefString::from(&args.string(1)).to_string();
    let mut result = None;
    if let Some(context) = frame.v8_context()
        && context.enter() == 1
    {
        let (mut value, mut exception) = (None, None);
        let wrapped = format!("String((() => {{ return ({code}); }})())");
        context.eval(
            Some(&wrapped.as_str().into()),
            Some(&"splash-eval".into()),
            1,
            Some(&mut value),
            Some(&mut exception),
        );
        if exception.is_none() {
            result = value.filter(|v| v.is_string() == 1).map(|v| CefString::from(&v.string_value()).to_string());
        }
        context.exit();
    }
    let Some(mut reply) = process_message_create(Some(&REPLY.into())) else { return true };
    if let Some(out) = reply.argument_list() {
        out.set_int(0, id);
        out.set_bool(1, result.is_some() as _);
        out.set_string(2, Some(&result.unwrap_or_default().as_str().into()));
    }
    frame.send_process_message(ProcessId::BROWSER, Some(&mut reply));
    true
}

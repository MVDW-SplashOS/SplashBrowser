//! Picture-in-Picture.
//!
//! Chromium's own Picture-in-Picture needs browser windows a windowless CEF
//! does not have: `requestPictureInPicture()` fails with "not available". So
//! the page's API is replaced: a request marks the video (`data-splash-pip`),
//! a style shows only that video, filling the page, and the browser process
//! is told (`picture-in-picture` signal). The app then moves the whole view
//! into a small window of its own; closing it undoes all of this
//! ([`WebView::leave_picture_in_picture`]).
//!
//! The DOM is shared between the page and extension content scripts (the
//! Google Picture-in-Picture extension calls the API from one), so the
//! marker and the style are what count, not any script's state.

use cef::*;

use crate::webview::WebView;

const ENTER: &str = "splash-pip";
const EXIT: &str = "splash-pip-exit";

/// Installs the API replacement; `report(true)` on a request, `report(false)`
/// on `document.exitPictureInPicture()`.
const PIP_JS: &str = r#"(function (report) {
  const STYLE = 'splash-pip-style';
  const css = '[data-splash-pip]{position:fixed!important;inset:0!important;left:0!important;top:0!important;' +
    'width:100vw!important;height:100vh!important;max-width:none!important;max-height:none!important;margin:0!important;' +
    'z-index:2147483647!important;background:#000!important;object-fit:contain!important;transform:none!important;' +
    'visibility:visible!important}' +
    'html,body{overflow:hidden!important;background:#000!important}body *{visibility:hidden!important}';
  const current = () => document.querySelector('video[data-splash-pip]');
  const fakeWindow = v => ({ width: innerWidth, height: innerHeight, onresize: null,
    addEventListener() {}, removeEventListener() {}, dispatchEvent() { return true; } });
  HTMLVideoElement.prototype.requestPictureInPicture = function () {
    const old = current();
    if (old && old !== this) old.removeAttribute('data-splash-pip');
    this.setAttribute('data-splash-pip', '');
    let style = document.getElementById(STYLE);
    if (!style) {
      style = document.createElement('style');
      style.id = STYLE;
      (document.head || document.documentElement).appendChild(style);
    }
    style.textContent = css;
    report(true);
    const win = fakeWindow(this);
    setTimeout(() => this.dispatchEvent(Object.assign(new Event('enterpictureinpicture', { bubbles: true }), { pictureInPictureWindow: win })), 0);
    return Promise.resolve(win);
  };
  Object.defineProperty(Document.prototype, 'pictureInPictureElement', { configurable: true, get: current });
  Object.defineProperty(Document.prototype, 'pictureInPictureEnabled', { configurable: true, get: () => true });
  Document.prototype.exitPictureInPicture = function () {
    if (!current()) return Promise.reject(new DOMException('Not in Picture-in-Picture', 'InvalidStateError'));
    report(false);
    return Promise.resolve();
  };
})"#;

/// Toggles Picture-in-Picture for the video with source `SRC` (or the
/// largest one showing) in the main frame; returns "on", "off" or "none".
const TOGGLE_JS: &str = r#"(() => {
  if (document.pictureInPictureElement) { document.exitPictureInPicture(); return 'off'; }
  const src = SRC;
  const videos = [...document.querySelectorAll('video')].filter(v => v.readyState > 0);
  const area = v => v.offsetWidth * v.offsetHeight;
  const v = videos.find(v => src && v.currentSrc === src) || videos.sort((a, b) => area(b) - area(a))[0];
  if (!v) return 'none';
  v.requestPictureInPicture();
  return 'on';
})()"#;

pub(crate) fn toggle_js(source: Option<&str>) -> String {
    TOGGLE_JS.replace("SRC", &serde_json::to_string(&source.unwrap_or_default()).unwrap_or_default())
}

/// Undoes a request (run by the browser's exit message, in the page).
const LEAVE_JS: &str = r#"(() => {
  const style = document.getElementById('splash-pip-style');
  if (style) style.remove();
  for (const v of document.querySelectorAll('[data-splash-pip]')) {
    v.removeAttribute('data-splash-pip');
    v.dispatchEvent(new Event('leavepictureinpicture', { bubbles: true }));
  }
})()"#;

/// Renderer: every web page gets the replacement.
pub(crate) fn on_context_created(frame: &mut Frame, context: &mut V8Context) {
    let url = CefString::from(&frame.url()).to_string();
    if !(url.starts_with("http") || url.starts_with("file:")) {
        return;
    }
    let mut handler = Report::new(frame.clone());
    let Some(report) = v8_value_create_function(Some(&"report".into()), Some(&mut handler)) else { return };
    let (mut install, mut exception) = (None, None);
    context.eval(Some(&PIP_JS.into()), Some(&"splash-pip".into()), 1, Some(&mut install), Some(&mut exception));
    if let Some(install) = install {
        install.execute_function(None, Some(&[Some(report)]));
    }
}

/// Renderer: the browser left Picture-in-Picture. True when it was that.
pub(crate) fn on_renderer_message(frame: &mut Frame, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != EXIT {
        return false;
    }
    if let Some(context) = frame.v8_context() {
        let (mut retval, mut exception) = (None, None);
        context.eval(Some(&LEAVE_JS.into()), Some(&"splash-pip".into()), 1, Some(&mut retval), Some(&mut exception));
    }
    true
}

wrap_v8_handler! {
    struct Report {
        frame: Frame,
    }

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let enter = arguments.and_then(|a| a.first()?.as_ref().map(|v| v.bool_value() == 1)).unwrap_or(false);
            let Some(mut message) = process_message_create(Some(&ENTER.into())) else { return 0 };
            if let Some(args) = message.argument_list() {
                args.set_bool(0, enter as _);
            }
            self.frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            1
        }
    }
}

/// Browser: a frame entered or left. True when the message was one.
pub(crate) fn on_browser_message(view: Option<WebView>, frame: Option<&Frame>, message: &ProcessMessage) -> bool {
    if CefString::from(&message.name()).to_string() != ENTER {
        return false;
    }
    let (Some(view), Some(frame), Some(args)) = (view, frame, message.argument_list()) else { return true };
    view.picture_in_picture_request(frame.clone(), args.bool(0) == 1);
    true
}

/// Browser: tells `frame` to show the page normally again.
pub(crate) fn send_exit(frame: &Frame) {
    if let Some(mut message) = process_message_create(Some(&EXIT.into())) {
        frame.send_process_message(ProcessId::RENDERER, Some(&mut message));
    }
}

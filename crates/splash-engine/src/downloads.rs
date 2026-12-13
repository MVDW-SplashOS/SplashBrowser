//! Downloads and saving pages.
//!
//! A download the page starts (a link, a file the browser cannot show) goes
//! to the handler set with [`set_download_handler`], which decides where it
//! goes ([`DownloadRequest::save_to`]) or drops it
//! ([`DownloadRequest::cancel`]); then [`set_download_observer`] hears its
//! progress. [`WebView::download`] starts one to a path chosen beforehand
//! (the handler is not asked). [`WebView::save_page`] writes the page itself.
//!
//! Everything runs on the CEF UI thread (= the GTK main thread).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use cef::*;
use gtk::glib;

use crate::webview::WebView;

/// A download that waits for a place on disk.
pub struct DownloadRequest {
    /// The same id comes back in [`DownloadProgress`].
    pub id: u32,
    pub url: String,
    /// The page that started it.
    pub page_url: String,
    pub suggested_name: String,
    pub mime: String,
    /// -1: not known.
    pub total: i64,
    callback: BeforeDownloadCallback,
}

impl DownloadRequest {
    /// Download to `path` (the folder must exist).
    pub fn save_to(self, path: &Path) {
        self.callback.cont(Some(&path.display().to_string().as_str().into()), 0);
    }

    /// Do not download.
    pub fn cancel(self) {
        cancel_download(self.id);
        // CEF needs a path before it can cancel: a throwaway one
        let tmp = std::env::temp_dir().join(format!("splash-cancelled-{}-{}", std::process::id(), self.id));
        self.callback.cont(Some(&tmp.display().to_string().as_str().into()), 0);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadState {
    Running,
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct DownloadProgress {
    pub id: u32,
    pub url: String,
    pub path: PathBuf,
    pub received: i64,
    /// -1: not known.
    pub total: i64,
    /// bytes per second
    pub speed: i64,
    pub state: DownloadState,
}

type Handler = Box<dyn Fn(Option<WebView>, DownloadRequest)>;
type Observer = Box<dyn Fn(&DownloadProgress)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = RefCell::default();
    static OBSERVER: RefCell<Option<Observer>> = RefCell::default();
    /// running downloads, to cancel them
    static ITEMS: RefCell<HashMap<u32, DownloadItemCallback>> = RefCell::default();
    /// cancelled before CEF said it runs
    static CANCELLED: RefCell<HashSet<u32>> = RefCell::default();
    /// downloads started by WebView::download: url → path
    static CHOSEN: RefCell<Vec<(String, PathBuf)>> = RefCell::default();
    /// finished ones (CEF repeats the last update)
    static FINISHED: RefCell<HashSet<u32>> = RefCell::default();
}

/// Who decides where downloads go. Without one they go to ~/Downloads under
/// the suggested name.
pub fn set_download_handler(f: impl Fn(Option<WebView>, DownloadRequest) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

thread_local! {
    static SCHEMES: RefCell<Option<(Vec<String>, SchemeHandler)>> = RefCell::default();
}

type SchemeHandler = Box<dyn Fn(&str) -> bool>;

/// Addresses with these schemes (`magnet`) are not for the engine: a page
/// going to one asks `f`, which hands it to an app and says true to stop
/// the navigation.
pub fn set_scheme_handler(schemes: &[&str], f: impl Fn(&str) -> bool + 'static) {
    let schemes = schemes.iter().map(|s| s.to_ascii_lowercase()).collect();
    SCHEMES.with_borrow_mut(|h| *h = Some((schemes, Box::new(f))));
}

/// Is `url` for the scheme handler, which took it?
pub(crate) fn hand_over(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else { return false };
    let scheme = scheme.to_ascii_lowercase();
    SCHEMES.with_borrow(|h| h.as_ref().is_some_and(|(schemes, f)| schemes.contains(&scheme) && f(url)))
}

/// Hears every download's progress (about once a second, and at the end).
pub fn set_download_observer(f: impl Fn(&DownloadProgress) + 'static) {
    OBSERVER.with_borrow_mut(|o| *o = Some(Box::new(f)));
}

/// Stop a download; the observer hears `Cancelled`.
pub fn cancel_download(id: u32) {
    match ITEMS.with_borrow(|i| i.get(&id).cloned()) {
        Some(cb) => cb.cancel(),
        None => {
            CANCELLED.with_borrow_mut(|c| c.insert(id));
        }
    }
}

fn downloads_dir() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
}

/// What a page can be saved as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageFormat {
    /// One file with the images and styles (MHTML).
    SingleFile,
    /// The HTML only.
    HtmlOnly,
}

impl WebView {
    /// Download `url` to `path`, not asking the download handler.
    pub fn download(&self, url: &str, path: &Path) {
        let Some(host) = self.cef_host() else { return };
        CHOSEN.with_borrow_mut(|c| c.push((url.to_string(), path.to_path_buf())));
        host.start_download(Some(&url.into()));
    }

    /// Write the page to `path`; `done` gets the size or what went wrong.
    pub fn save_page(&self, path: &Path, format: PageFormat, done: impl FnOnce(Result<u64, String>) + 'static) {
        let Some(browser) = self.cef_browser() else { return done(Err("The page is not open".into())) };
        let path = path.to_path_buf();
        match format {
            PageFormat::HtmlOnly => {
                let Some(frame) = browser.main_frame() else { return done(Err("The page is not open".into())) };
                let mut visitor =
                    SourceVisitor::new(std::rc::Rc::new(RefCell::new(Some(Box::new(move |html: String| {
                        done(write(&path, html.as_bytes()))
                    })))));
                frame.source(Some(&mut visitor));
            }
            PageFormat::SingleFile => snapshot(&browser, path, Box::new(done)),
        }
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<u64, String> {
    // next to it first: a half-written page never has the final name
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(bytes.len() as u64)
}

type SourceDone = std::rc::Rc<RefCell<Option<Box<dyn FnOnce(String)>>>>;

wrap_string_visitor! {
    struct SourceVisitor {
        done: SourceDone,
    }

    impl CefStringVisitor {
        fn visit(&self, string: Option<&CefString>) {
            if let Some(done) = self.done.borrow_mut().take() {
                done(string.map(|s| s.to_string()).unwrap_or_default());
            }
        }
    }
}

// ---- MHTML through DevTools: Page.captureSnapshot ----------------------------

type SnapshotDone = Box<dyn FnOnce(Result<u64, String>)>;

thread_local! {
    static SNAPSHOTS: RefCell<HashMap<i32, (PathBuf, SnapshotDone, Registration)>> = RefCell::default();
    static NEXT_MESSAGE: Cell<i32> = const { Cell::new(0x5_0000) };
}

fn snapshot(browser: &Browser, path: PathBuf, done: SnapshotDone) {
    let Some(host) = browser.host() else { return done(Err("The page is not open".into())) };
    let mut observer = SnapshotObserver::new();
    let Some(registration) = host.add_dev_tools_message_observer(Some(&mut observer)) else {
        return done(Err("Cannot reach the page".into()));
    };
    let id = NEXT_MESSAGE.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    });
    let mut params = dictionary_value_create();
    if let Some(p) = params.as_mut() {
        p.set_string(Some(&"format".into()), Some(&"mhtml".into()));
    }
    SNAPSHOTS.with_borrow_mut(|s| s.insert(id, (path, done, registration)));
    if host.execute_dev_tools_method(id, Some(&"Page.captureSnapshot".into()), params.as_mut()) == 0 {
        finish_snapshot(id, false, None);
    }
}

fn finish_snapshot(id: i32, success: bool, result: Option<&[u8]>) {
    let Some((path, done, _registration)) = SNAPSHOTS.with_borrow_mut(|s| s.remove(&id)) else { return };
    let data = result.and_then(|r| serde_json::from_slice::<serde_json::Value>(r).ok());
    let mhtml = data.as_ref().and_then(|d| d.get("data")).and_then(|d| d.as_str());
    match (success, mhtml) {
        (true, Some(m)) => done(write(&path, m.as_bytes())),
        _ => {
            let msg = data
                .as_ref()
                .and_then(|d| d.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("The page cannot be saved as one file");
            done(Err(msg.to_string()))
        }
    }
}

wrap_dev_tools_message_observer! {
    struct SnapshotObserver {}

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: ::std::os::raw::c_int,
            success: ::std::os::raw::c_int,
            result: Option<&[u8]>,
        ) {
            finish_snapshot(message_id, success != 0, result);
        }
    }
}

// ---- the CEF download handler ------------------------------------------------

wrap_download_handler! {
    pub(crate) struct SplashDownloadHandler {
        view: glib::WeakRef<WebView>,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else { return 0 };
            let url = CefString::from(&item.url()).to_string();
            let name = suggested_name.map(|s| s.to_string()).unwrap_or_default();
            let chosen = CHOSEN.with_borrow_mut(|c| c.iter().position(|(u, _)| *u == url).map(|i| c.remove(i).1));
            if let Some(path) = chosen {
                callback.cont(Some(&path.display().to_string().as_str().into()), 0);
                return 1;
            }
            let view = self.view.upgrade();
            let request = DownloadRequest {
                id: item.id(),
                url,
                page_url: view.as_ref().map(|v| v.uri()).unwrap_or_default(),
                suggested_name: name.clone(),
                mime: CefString::from(&item.mime_type()).to_string(),
                total: item.total_bytes(),
                callback: callback.clone(),
            };
            let handled = HANDLER.with_borrow(|h| match h {
                Some(h) => {
                    h(view, request);
                    true
                }
                None => false,
            });
            if !handled {
                let name = if name.is_empty() { "download".to_string() } else { name };
                callback.cont(Some(&downloads_dir().join(name).display().to_string().as_str().into()), 0);
            }
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let id = item.id();
            if FINISHED.with_borrow(|f| f.contains(&id)) {
                return;
            }
            if let Some(cb) = callback {
                if CANCELLED.with_borrow_mut(|c| c.remove(&id)) {
                    cb.cancel();
                }
                ITEMS.with_borrow_mut(|i| i.insert(id, cb.clone()));
            }
            let state = if item.is_complete() != 0 {
                DownloadState::Done
            } else if item.is_canceled() != 0 {
                DownloadState::Cancelled
            } else if item.is_interrupted() != 0 {
                DownloadState::Failed(format!("Interrupted ({:?})", item.interrupt_reason().as_ref()))
            } else {
                DownloadState::Running
            };
            let path = PathBuf::from(CefString::from(&item.full_path()).to_string());
            if state != DownloadState::Running {
                ITEMS.with_borrow_mut(|i| i.remove(&id));
                FINISHED.with_borrow_mut(|f| f.insert(id));
            }
            // a download cancelled before it had a place: nothing to tell,
            // and nothing to keep
            if state == DownloadState::Cancelled && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("splash-cancelled-")) {
                let _ = std::fs::remove_file(&path);
                return;
            }
            let progress = DownloadProgress {
                id,
                url: CefString::from(&item.url()).to_string(),
                path,
                received: item.received_bytes(),
                total: item.total_bytes(),
                speed: item.current_speed(),
                state,
            };
            OBSERVER.with_borrow(|o| {
                if let Some(o) = o {
                    o(&progress)
                }
            });
        }
    }
}

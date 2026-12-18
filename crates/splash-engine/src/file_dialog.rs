//! File choosers pages ask for (`<input type=file>`, `showOpenFilePicker`,
//! `showSaveFilePicker`): the handler set with [`set_file_chooser`] shows
//! one and answers the [`FileChooserRequest`]. Without a handler CEF has
//! none on Linux (it would need its own GTK), so the page gets nothing.
//!
//! Runs on the CEF UI thread (= the GTK main thread).

use std::cell::RefCell;
use std::path::PathBuf;

use cef::*;
use gtk::glib;

use crate::webview::WebView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChooserMode {
    Open,
    OpenMultiple,
    OpenFolder,
    Save,
}

/// What a page asks to choose.
pub struct FileChooserRequest {
    pub mode: FileChooserMode,
    /// The page's title for the dialog ("" for the usual one).
    pub title: String,
    /// A suggested file or folder ("" for none).
    pub default_path: String,
    /// What the page accepts: MIME types (`image/*`, `application/pdf`)
    /// and extensions (`.pdf`), as in the `accept` attribute. Empty: any
    /// file.
    pub accept: Vec<String>,
    callback: FileDialogCallback,
}

impl FileChooserRequest {
    /// The chosen files (or the folder).
    pub fn choose(self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return self.cancel();
        }
        let mut list = CefStringList::new();
        for p in paths {
            list.append(&p.display().to_string());
        }
        self.callback.cont(Some(&mut list));
    }

    pub fn cancel(self) {
        self.callback.cancel();
    }
}

type Handler = Box<dyn Fn(Option<WebView>, FileChooserRequest)>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = RefCell::default();
}

/// Who shows file choosers for pages.
pub fn set_file_chooser(f: impl Fn(Option<WebView>, FileChooserRequest) + 'static) {
    HANDLER.with_borrow_mut(|h| *h = Some(Box::new(f)));
}

wrap_dialog_handler! {
    pub(crate) struct SplashDialogHandler {
        view: glib::WeakRef<WebView>,
    }

    impl DialogHandler {
        fn on_file_dialog(
            &self,
            _browser: Option<&mut Browser>,
            mode: FileDialogMode,
            title: Option<&CefString>,
            default_file_path: Option<&CefString>,
            accept_filters: Option<&mut CefStringList>,
            _accept_extensions: Option<&mut CefStringList>,
            _accept_descriptions: Option<&mut CefStringList>,
            callback: Option<&mut FileDialogCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else { return 0 };
            if HANDLER.with_borrow(|h| h.is_none()) {
                return 0;
            }
            let mode = match mode {
                FileDialogMode::OPEN_MULTIPLE => FileChooserMode::OpenMultiple,
                FileDialogMode::OPEN_FOLDER => FileChooserMode::OpenFolder,
                FileDialogMode::SAVE => FileChooserMode::Save,
                _ => FileChooserMode::Open,
            };
            let request = FileChooserRequest {
                mode,
                title: title.map(|t| t.to_string()).unwrap_or_default(),
                default_path: default_file_path.map(|t| t.to_string()).unwrap_or_default(),
                accept: accept_filters.map(crate::media::string_list).unwrap_or_default(),
                callback: callback.clone(),
            };
            log::info!("file chooser: {:?}, accepts {:?}", request.mode, request.accept);
            let view = self.view.upgrade();
            HANDLER.with_borrow(|h| {
                if let Some(h) = h {
                    h(view, request)
                }
            });
            1
        }
    }
}

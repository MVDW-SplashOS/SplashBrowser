//! File choosers for pages (`<input type=file>`): GTK's file dialog. On
//! SplashOS the browser makes GTK use the desktop portal (see
//! [`use_portal`]), so SplashOS's file chooser (SplashFiles) shows it.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};
use splash_engine::{FileChooserMode, FileChooserRequest, WebView};

/// On SplashOS: GTK asks the desktop portal for file choosers (and for
/// opening files), as it does inside Flatpak. Call before GTK starts.
pub fn use_portal() {
    if !crate::on_splashos() {
        return;
    }
    let mut debug = std::env::var("GDK_DEBUG").unwrap_or_default();
    if debug.split([',', ':', ' ']).any(|f| f == "portals") {
        return;
    }
    if !debug.is_empty() {
        debug.push(',');
    }
    debug.push_str("portals");
    // SAFETY: called first thing in main, before any other thread starts.
    unsafe { std::env::set_var("GDK_DEBUG", debug) };
}

/// Install the handler (once per process).
pub fn install() {
    splash_engine::set_file_chooser(|view, request| show(view.as_ref(), request));
}

/// The filter for what the page accepts (`image/*`, `.pdf`), if it says.
pub fn filter(accept: &[String]) -> Option<gtk::FileFilter> {
    let filter = gtk::FileFilter::new();
    let mut any = false;
    for a in accept.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
        if let Some(ext) = a.strip_prefix('.') {
            filter.add_suffix(ext);
        } else if a.contains('/') {
            filter.add_mime_type(a);
        } else {
            continue;
        }
        any = true;
    }
    any.then(|| {
        filter.set_name(Some("Accepted Files"));
        filter
    })
}

fn show(view: Option<&WebView>, request: FileChooserRequest) {
    let parent = view.and_then(|v| v.root()).and_downcast::<gtk::Window>();
    let title = match (request.title.as_str(), request.mode) {
        ("", FileChooserMode::OpenMultiple) => "Choose Files",
        ("", FileChooserMode::OpenFolder) => "Choose a Folder",
        ("", FileChooserMode::Save) => "Save File",
        ("", FileChooserMode::Open) => "Choose a File",
        (t, _) => t,
    };
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    if let Some(f) = filter(&request.accept) {
        let all = gtk::FileFilter::new();
        all.set_name(Some("All Files"));
        all.add_pattern("*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&f);
        filters.append(&all);
        dialog.set_filters(Some(&filters));
        dialog.set_default_filter(Some(&f));
    }
    if !request.default_path.is_empty() {
        let path = Path::new(&request.default_path);
        if path.is_dir() {
            dialog.set_initial_folder(Some(&gio::File::for_path(path)));
        } else if path.is_absolute() {
            dialog.set_initial_file(Some(&gio::File::for_path(path)));
        } else if let Some(name) = path.file_name() {
            dialog.set_initial_name(Some(&name.to_string_lossy()));
        }
    }
    let parent = parent.as_ref();
    let none = None::<&gio::Cancellable>;
    let one = |r: Result<gio::File, glib::Error>| r.ok().and_then(|f| f.path()).into_iter().collect::<Vec<PathBuf>>();
    match request.mode {
        FileChooserMode::Open => dialog.open(parent, none, move |r| request.choose(&one(r))),
        FileChooserMode::OpenFolder => dialog.select_folder(parent, none, move |r| request.choose(&one(r))),
        FileChooserMode::Save => dialog.save(parent, none, move |r| request.choose(&one(r))),
        FileChooserMode::OpenMultiple => dialog.open_multiple(parent, none, move |r| {
            let paths = r
                .ok()
                .map(|files| {
                    files.iter::<gio::File>().filter_map(|f| f.ok().and_then(|f| f.path())).collect::<Vec<_>>()
                })
                .unwrap_or_default();
            request.choose(&paths)
        }),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts() {
        assert!(super::filter(&[]).is_none());
        assert!(super::filter(&["".into(), "nonsense".into()]).is_none());
        assert!(super::filter(&["image/*".into(), ".pdf".into()]).is_some());
    }
}

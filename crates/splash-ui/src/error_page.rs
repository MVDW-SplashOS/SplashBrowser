//! The page shown when a page cannot be loaded, in place of Chromium's: an
//! AdwStatusPage over the tab, saying what went wrong in plain words, with
//! Try Again (and a search, when the site does not exist).

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use splash_engine::WebView;

struct Explained {
    icon: &'static str,
    title: &'static str,
    body: String,
    /// Offer a web search for the address.
    search: bool,
}

/// Chromium's net error `code` (net_error_list.h) for `host`, in words.
fn explain(code: i32, host: &str) -> Explained {
    let host = if host.is_empty() { "The site".to_string() } else { host.to_string() };
    let e = |icon, title, body: String, search| Explained { icon, title, body, search };
    match code {
        -106 => {
            e("network-offline-symbolic", "You’re Offline", "Connect to the internet, then try again.".into(), false)
        }
        -105 | -137 => e(
            "edit-find-symbolic",
            "Site Not Found",
            format!("No site called {host} could be found. Check the address for typos, or search for it."),
            true,
        ),
        -102 => e("network-error-symbolic", "Connection Refused", format!("{host} refused the connection."), false),
        -7 | -118 => e(
            "network-error-symbolic",
            "Connection Timed Out",
            format!("{host} took too long to respond. It may be busy or down."),
            false,
        ),
        -100 | -101 | -324 => e(
            "network-error-symbolic",
            "Connection Interrupted",
            format!("The connection to {host} was interrupted while the page was loading."),
            false,
        ),
        -109 | -21 => e(
            "network-no-route-symbolic",
            "Can’t Reach the Site",
            format!("{host} can’t be reached from this network."),
            false,
        ),
        -130..=-110 if code != -118 => e(
            "channel-insecure-symbolic",
            "Secure Connection Failed",
            format!("A secure connection to {host} could not be made."),
            false,
        ),
        -299..=-200 => e(
            "channel-insecure-symbolic",
            "Connection Not Secure",
            format!(
                "{host}’s security certificate is not valid, so the page was not opened. \
                 Someone may be trying to read or change what you send."
            ),
            false,
        ),
        -6 => e("computer-fail-symbolic", "File Not Found", "The file does not exist or was moved.".into(), false),
        -20 => e("dialog-warning-symbolic", "Page Blocked", "The content blocker blocked this page.".into(), false),
        _ => e(
            "dialog-warning-symbolic",
            "Page Unavailable",
            format!("{host} could not be loaded. Try again in a moment."),
            false,
        ),
    }
}

/// Puts `view` in an overlay that shows the error page whenever the view's
/// page fails to load. `search` searches the web for words.
pub fn wrap(view: &WebView, search: Rc<dyn Fn(&str)>) -> gtk::Overlay {
    let overlay = gtk::Overlay::builder().child(view).build();
    let status = adw::StatusPage::builder().visible(false).css_classes(["view"]).build();
    overlay.add_overlay(&status);
    let show = move |view: &WebView| {
        let code = view.load_error();
        if code == 0 {
            status.set_visible(false);
            return;
        }
        let uri = view.load_error_uri();
        let host = glib::Uri::parse(&uri, glib::UriFlags::NONE)
            .ok()
            .and_then(|u| u.host())
            .map(|h| h.to_string())
            .unwrap_or_default();
        let e = explain(code, &host);
        status.set_icon_name(Some(e.icon));
        status.set_title(e.title);
        status.set_description(Some(&glib::markup_escape_text(&e.body)));

        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        let again = gtk::Button::builder().label("Try Again").css_classes(["pill", "suggested-action"]).build();
        let (v, u) = (view.downgrade(), uri.clone());
        again.connect_clicked(move |_| {
            if let Some(v) = v.upgrade() {
                v.load_uri(&u);
            }
        });
        buttons.append(&again);
        if e.search && !host.is_empty() {
            let find = gtk::Button::builder().label("Search the Web").css_classes(["pill"]).build();
            let (search, words) = (search.clone(), host.trim_start_matches("www.").to_string());
            find.connect_clicked(move |_| search(&words));
            buttons.append(&find);
        }
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
        content.append(&buttons);
        let detail = view.load_error_text();
        if !detail.is_empty() {
            content.append(
                &gtk::Label::builder().label(&detail).css_classes(["dim-label", "caption"]).selectable(true).build(),
            );
        }
        status.set_child(Some(&content));
        status.set_visible(true);
    };
    view.connect_load_error_notify(show);
    overlay
}

#[cfg(test)]
mod tests {
    #[test]
    fn explains_errors() {
        assert_eq!(super::explain(-105, "nope.example").title, "Site Not Found");
        assert!(super::explain(-105, "nope.example").search);
        assert_eq!(super::explain(-106, "").title, "You’re Offline");
        assert_eq!(super::explain(-202, "a.example").title, "Connection Not Secure");
        assert_eq!(super::explain(-118, "a.example").title, "Connection Timed Out");
        assert_eq!(super::explain(-999, "a.example").title, "Page Unavailable");
    }
}

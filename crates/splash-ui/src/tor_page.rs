//! Tor windows' own widgets: the tab strip icon, which shows the Tor
//! connection, and the blank tab, which says what Tor windows are and how
//! connecting goes (pages wait for Tor; see splash_engine's tor.rs).

use std::rc::Rc;

use adw::prelude::*;
use splash_engine::{TorStatus, WebView, connect_tor_status, disconnect_tor_status, tor_status};

/// Adwaita's VPN icons for the Tor connection's states.
fn icon_for(status: &TorStatus) -> &'static str {
    match status {
        TorStatus::Connected => "network-vpn-symbolic",
        TorStatus::Connecting { .. } => "network-vpn-acquiring-symbolic",
        TorStatus::Failed(_) => "network-vpn-no-route-symbolic",
        TorStatus::Stopped => "network-vpn-disconnected-symbolic",
    }
}

fn describe(status: &TorStatus) -> String {
    match status {
        TorStatus::Connected => "Connected to Tor".into(),
        TorStatus::Connecting { percent, .. } => format!("Connecting to Tor… {percent}%"),
        TorStatus::Failed(why) => format!("Not connected to Tor: {why}"),
        TorStatus::Stopped => "Not connected to Tor".into(),
    }
}

/// Calls `f` now and on every Tor status change while `widget` lives.
fn follow(widget: &impl IsA<gtk::Widget>, f: impl Fn(&TorStatus) + 'static) {
    f(&tor_status());
    let id = connect_tor_status(f);
    widget.connect_destroy(move |_| disconnect_tor_status(id));
}

/// The Tor window's mark in the tab strip (as the private icon).
pub fn strip_icon() -> gtk::Image {
    let icon = gtk::Image::builder().pixel_size(16).css_classes(["private-icon"]).build();
    let i = icon.downgrade();
    follow(&icon, move |status| {
        if let Some(icon) = i.upgrade() {
            icon.set_icon_name(Some(icon_for(status)));
            icon.set_tooltip_text(Some(&format!(
                "Tor window: pages go through the Tor network and leave nothing behind\n{}",
                describe(status)
            )));
        }
    });
    icon
}

const ABOUT: &str = "Pages in Tor windows go through the Tor network. Sites see the address of a \
     Tor relay instead of yours, and your network and internet provider see that you use Tor, \
     but not which sites you visit. Every site gets its own Tor circuit.\n\n\
     As in private windows, nothing is kept in your history, and cookies and site data are \
     deleted when you close the last Tor window. Extensions don't run here.\n\n\
     A Tor window is not Tor Browser: sites can still tell this browser apart from others. \
     When your safety depends on it, use Tor Browser.";

/// A Tor window's blank tab, also shown while a page waits for Tor.
pub fn attach(overlay: &gtk::Overlay, view: &WebView) {
    let progress = gtk::ProgressBar::builder().width_request(260).halign(gtk::Align::Center).build();
    let state = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).build();
    let retry = gtk::Button::builder()
        .label("Try Again")
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .visible(false)
        .build();
    retry.connect_clicked(|_| {
        // a failed start leaves pages waiting: they load once it connects
        if let TorStatus::Failed(_) | TorStatus::Stopped = tor_status() {
            splash_engine::retry_tor();
        }
    });
    let child = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    child.append(&state);
    child.append(&progress);
    child.append(&retry);
    let status = adw::StatusPage::builder()
        .icon_name("network-vpn-symbolic")
        .title("Tor Window")
        .description(ABOUT)
        .child(&child)
        .css_classes(["new-tab-page", "private-page"])
        .visible(false)
        .build();
    overlay.add_overlay(&status);

    let (p, s, r) = (progress.downgrade(), state.downgrade(), retry.downgrade());
    follow(&status, move |tor| {
        let (Some(progress), Some(state), Some(retry)) = (p.upgrade(), s.upgrade(), r.upgrade()) else { return };
        state.set_label(&describe(tor));
        match tor {
            TorStatus::Connecting { percent, summary } => {
                progress.set_fraction(f64::from(*percent) / 100.0);
                progress.set_text(Some(summary));
                progress.set_show_text(!summary.is_empty());
            }
            _ => progress.set_fraction(0.0),
        }
        progress.set_visible(matches!(tor, TorStatus::Connecting { .. }));
        retry.set_visible(matches!(tor, TorStatus::Failed(_)));
        state.set_css_classes(if matches!(tor, TorStatus::Failed(_)) { &["error"] } else { &["dim-label"] });
    });

    let update = move |view: &WebView| {
        let uri = view.uri();
        status.set_visible((uri.is_empty() || uri == "about:blank") && view.load_error() == 0);
    };
    let update = Rc::new(update);
    let u = update.clone();
    view.connect_uri_notify(move |v| u(v));
    let u = update.clone();
    view.connect_load_error_notify(move |v| u(v));
    update(view);
}

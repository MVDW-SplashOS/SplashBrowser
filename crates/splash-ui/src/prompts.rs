//! What pages ask of the user, as Chrome shows it:
//!
//! - JavaScript dialogs (`alert`, `confirm`, `prompt`, and "Leave site?"
//!   before a page with unsaved changes unloads) as dialogs over the tab,
//!   headed "example.com says". A background tab's dialog waits until the
//!   tab is in front.
//! - Permission requests as a popover from the address bar: "example.com
//!   wants to: Use your camera", Block or Allow; closing it is "not now".
//!   One at a time, when the asking tab is in front.
//!
//! Chromium remembers Allow and Block for permission prompts itself.
//! Camera, microphone and screen requests it asks again each time, so the
//! answers are kept here, per site (table `site_permissions`); a private or
//! Tor window's answers last until the browser closes.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use splash_engine::{JsDialog, JsDialogKind, Permission, PermissionRequest, PromptEvent, WebView};

use crate::db;

pub fn install() {
    load();
    splash_engine::set_prompts(|view, event| match event {
        PromptEvent::JsDialog(dialog) => match view {
            Some(view) => js_dialog(&view, dialog),
            None => dialog.cancel(),
        },
        PromptEvent::JsDialogReset => {
            if let Some(view) = view {
                close_js_dialog(&view);
            }
        }
        PromptEvent::Permission(request) => match view {
            Some(view) => permission(&view, request),
            None => request.dismiss(),
        },
        PromptEvent::PermissionDismissed(id) => withdrawn(id),
    });
}

// ---- JavaScript dialogs ----

/// The open dialog of each page, to close when the page goes away.
type OpenDialog = (glib::WeakRef<WebView>, adw::AlertDialog, Rc<RefCell<Option<JsDialog>>>);

thread_local! {
    static OPEN: RefCell<Vec<OpenDialog>> = const { RefCell::new(Vec::new()) };
}

/// "example.com" of "https://example.com/a", "This page" for none.
pub(crate) fn site_name(origin: &str) -> String {
    glib::Uri::parse(origin, glib::UriFlags::NONE)
        .ok()
        .and_then(|u| u.host())
        .map(|h| h.trim_start_matches("www.").to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "This page".to_string())
}

/// Runs `f` once `view` is shown (its tab in front), now if it is.
fn when_shown(view: &WebView, f: impl FnOnce() + 'static) {
    if view.is_mapped() {
        return f();
    }
    let f = RefCell::new(Some(f));
    let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
    let held = id.clone();
    *id.borrow_mut() = Some(view.connect_map(move |v| {
        if let Some(f) = f.borrow_mut().take() {
            if let Some(id) = held.borrow_mut().take() {
                v.disconnect(id);
            }
            // after the tab switch has settled
            glib::idle_add_local_once(f);
        }
    }));
}

fn js_dialog(view: &WebView, dialog: JsDialog) {
    let weak = view.downgrade();
    when_shown(view, move || {
        let Some(view) = weak.upgrade() else { return dialog.cancel() };
        present_js_dialog(&view, dialog);
    });
}

fn present_js_dialog(view: &WebView, dialog: JsDialog) {
    let (heading, body) = match dialog.kind {
        JsDialogKind::BeforeUnload { reload } => (
            if reload { "Reload site?" } else { "Leave site?" }.to_string(),
            "Changes you made may not be saved.".to_string(),
        ),
        _ => {
            let name = site_name(&dialog.origin);
            let heading = if name == "This page" { "This page says".to_string() } else { format!("{name} says") };
            (heading, dialog.message.clone())
        }
    };
    let alert = adw::AlertDialog::new(Some(&heading), Some(&body));
    alert.set_body_use_markup(false);
    let kind = dialog.kind;
    let entry = (kind == JsDialogKind::Prompt).then(|| {
        let entry = gtk::Entry::builder().text(&dialog.default_text).activates_default(true).build();
        alert.set_extra_child(Some(&entry));
        entry
    });
    match kind {
        JsDialogKind::Alert => {
            alert.add_response("ok", "OK");
            alert.set_close_response("ok");
        }
        JsDialogKind::Confirm | JsDialogKind::Prompt => {
            alert.add_responses(&[("cancel", "Cancel"), ("ok", "OK")]);
            alert.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
            alert.set_close_response("cancel");
        }
        JsDialogKind::BeforeUnload { reload } => {
            let label = if reload { "Reload" } else { "Leave" };
            alert.add_responses(&[("cancel", "Cancel"), ("ok", label)]);
            alert.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
            alert.set_close_response("cancel");
        }
    }
    alert.set_default_response(Some("ok"));
    let pending = Rc::new(RefCell::new(Some(dialog)));
    OPEN.with_borrow_mut(|o| {
        o.retain(|(v, ..)| v.upgrade().is_some());
        o.push((view.downgrade(), alert.clone(), pending.clone()));
    });
    let held = pending.clone();
    alert.connect_response(None, move |a, response| {
        OPEN.with_borrow_mut(|o| o.retain(|(_, d, _)| d != a));
        let Some(dialog) = held.borrow_mut().take() else { return };
        if response == "ok" {
            let text = entry.as_ref().map(|e| e.text().to_string());
            dialog.accept(text.as_deref());
        } else {
            dialog.cancel();
        }
    });
    alert.present(Some(view));
    if let Some(e) = alert.extra_child().and_downcast::<gtk::Entry>() {
        e.grab_focus();
        e.select_region(0, -1);
    }
}

/// The page went away: its dialog is answered by nobody.
fn close_js_dialog(view: &WebView) {
    let open: Vec<OpenDialog> = OPEN.with_borrow_mut(|o| {
        let (mine, rest) = o.drain(..).partition(|(v, ..)| v.upgrade().as_ref() == Some(view));
        *o = rest;
        mine
    });
    for (_, alert, pending) in open {
        // dropped unanswered: CEF has let go of it
        pending.borrow_mut().take();
        alert.force_close();
    }
}

// ---- permissions ----

/// What the prompt says a permission is for.
pub(crate) fn describe(p: Permission) -> (&'static str, &'static str) {
    use Permission::*;
    match p {
        Camera => ("camera-web-symbolic", "Use your camera"),
        Microphone => ("audio-input-microphone-symbolic", "Use your microphone"),
        ScreenVideo => ("video-display-symbolic", "See your screen"),
        ScreenAudio => ("audio-speakers-symbolic", "Hear your computer’s sound"),
        Location => ("find-location-symbolic", "Know your location"),
        Notifications => ("preferences-system-notifications-symbolic", "Show notifications"),
        Clipboard => ("edit-paste-symbolic", "See text and images you copy"),
        Midi => ("audio-x-generic-symbolic", "Use your MIDI devices"),
        StorageAccess => ("dialog-information-symbolic", "Use its cookies and data here"),
        WindowManagement => ("video-display-symbolic", "Manage windows on all your displays"),
        LocalFonts => ("font-x-generic-symbolic", "Use the fonts on your computer"),
        IdleDetection => ("preferences-desktop-screensaver-symbolic", "Know when you’re using your device"),
        ProtectedMedia => ("media-playback-start-symbolic", "Play protected content"),
        PointerLock => ("input-mouse-symbolic", "Lock and use your mouse"),
        KeyboardLock => ("input-keyboard-symbolic", "Lock and use your keyboard"),
        MultipleDownloads => ("folder-download-symbolic", "Download multiple files"),
        VirtualReality => ("dialog-information-symbolic", "Use your virtual reality devices"),
        AugmentedReality => ("dialog-information-symbolic", "Map the space around you"),
        HandTracking => ("dialog-information-symbolic", "Track your hands"),
        CameraPanTiltZoom => ("camera-web-symbolic", "Move your camera"),
        FileSystem => ("folder-symbolic", "Edit files on your computer"),
        ProtocolHandler => ("emblem-default-symbolic", "Open links of a kind"),
        LocalNetwork => ("network-wired-symbolic", "Connect to devices on your network"),
        Other => ("dialog-question-symbolic", "Use a feature of your browser"),
    }
}

/// The request on screen: its id, popover, and the request until answered.
type Shown = (u64, gtk::Popover, Rc<RefCell<Option<PermissionRequest>>>);

/// Remembered camera, microphone and screen answers: (origin, permission
/// key) → allowed; private sessions apart and never written down.
type Answers = HashMap<(String, String), bool>;

thread_local! {
    static ANSWERS: RefCell<Answers> = RefCell::default();
    static PRIVATE_ANSWERS: RefCell<Answers> = RefCell::default();
    /// Requests waiting for the one on screen.
    static QUEUE: RefCell<VecDeque<(glib::WeakRef<WebView>, PermissionRequest)>> = RefCell::default();
    /// The one on screen: its id and popover.
    static SHOWN: RefCell<Option<Shown>> = RefCell::default();
}

fn load() {
    let conn = db::shared();
    let read = || -> rusqlite::Result<Vec<(String, String, bool)>> {
        let mut st = conn.prepare("SELECT origin, permission, allowed FROM site_permissions")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
    };
    let rows = db::check("read the site permissions", read()).unwrap_or_default();
    ANSWERS.with_borrow_mut(|a| *a = rows.into_iter().map(|(o, p, v)| ((o, p), v)).collect());
}

fn answers(private: bool) -> &'static std::thread::LocalKey<RefCell<Answers>> {
    if private { &PRIVATE_ANSWERS } else { &ANSWERS }
}

/// The remembered answers of a request, if there is one for each.
fn remembered(view: &WebView, request: &PermissionRequest) -> Option<Vec<Permission>> {
    answers(view.is_private()).with_borrow(|a| {
        let mut allowed = Vec::new();
        for p in &request.permissions {
            if *a.get(&(request.origin.clone(), p.key().to_string()))? {
                allowed.push(*p);
            }
        }
        Some(allowed)
    })
}

fn remember(view: &WebView, origin: &str, permissions: &[Permission], allowed: bool) {
    let private = view.is_private();
    answers(private).with_borrow_mut(|a| {
        for p in permissions {
            a.insert((origin.to_string(), p.key().to_string()), allowed);
        }
    });
    if private {
        return;
    }
    let conn = db::shared();
    for p in permissions {
        let r = conn.execute(
            "INSERT INTO site_permissions (origin, permission, allowed) VALUES (?1, ?2, ?3)
             ON CONFLICT (origin, permission) DO UPDATE SET allowed = ?3",
            rusqlite::params![origin, p.key(), allowed],
        );
        db::check("save a site permission", r);
    }
}

/// The camera, microphone and screen answers kept for `origin`.
pub(crate) fn remembered_for(private: bool, origin: &str) -> Vec<(Permission, bool)> {
    use Permission::*;
    answers(private).with_borrow(|a| {
        [Camera, Microphone, ScreenVideo, ScreenAudio]
            .into_iter()
            .filter_map(|p| a.get(&(origin.to_string(), p.key().to_string())).map(|v| (p, *v)))
            .collect()
    })
}

/// Forgets them: the site asks again.
pub(crate) fn forget_site(private: bool, origin: &str) {
    answers(private).with_borrow_mut(|a| a.retain(|(o, _), _| o != origin));
    if !private {
        let r = db::shared().execute("DELETE FROM site_permissions WHERE origin = ?1", [origin]);
        db::check("forget the site permissions", r);
    }
}

fn permission(view: &WebView, request: PermissionRequest) {
    if request.is_media()
        && let Some(allowed) = remembered(view, &request)
    {
        log::info!("{}: remembered {:?} of {:?}", request.origin, allowed, request.permissions);
        return request.answer(&allowed);
    }
    QUEUE.with_borrow_mut(|q| q.push_back((view.downgrade(), request)));
    next();
}

/// Shows the next waiting request, when nothing is on screen.
fn next() {
    if SHOWN.with_borrow(|s| s.is_some()) {
        return;
    }
    let Some((weak, request)) = QUEUE.with_borrow_mut(|q| q.pop_front()) else { return };
    let Some(view) = weak.upgrade() else {
        request.dismiss();
        return next();
    };
    let held = Rc::new(RefCell::new(Some(request)));
    // reserved meanwhile, so nothing else comes first
    let id = held.borrow().as_ref().map(|r| r.id).unwrap_or_default();
    SHOWN.with_borrow_mut(|s| *s = Some((id, gtk::Popover::new(), held.clone())));
    let w = view.downgrade();
    let h = held.clone();
    when_shown(&view, move || match (w.upgrade(), h.borrow().is_some()) {
        (Some(view), true) => show_prompt(&view, h.clone()),
        _ => {
            if let Some(r) = h.borrow_mut().take() {
                r.dismiss();
            }
            SHOWN.with_borrow_mut(|s| *s = None);
            next();
        }
    });
}

fn show_prompt(view: &WebView, held: Rc<RefCell<Option<PermissionRequest>>>) {
    let Some(window) = view.root().and_downcast::<gtk::Window>() else {
        if let Some(r) = held.borrow_mut().take() {
            r.dismiss();
        }
        SHOWN.with_borrow_mut(|s| *s = None);
        return next();
    };
    let Some(inner) = crate::extension_host::window_of(&window) else {
        if let Some(r) = held.borrow_mut().take() {
            r.dismiss();
        }
        SHOWN.with_borrow_mut(|s| *s = None);
        return next();
    };
    let entry = inner.address_entry().clone();
    let (origin, permissions, id) = {
        let r = held.borrow();
        let r = r.as_ref().expect("request");
        (r.origin.clone(), r.permissions.clone(), r.id)
    };
    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .width_request(300)
        .build();
    list.append(
        &gtk::Label::builder()
            .label(format!("{} wants to", site_name(&origin)))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build(),
    );
    for p in &permissions {
        let (icon, text) = describe(*p);
        let row = gtk::Box::builder().spacing(10).build();
        row.append(&gtk::Image::from_icon_name(icon));
        row.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).build());
        list.append(&row);
    }
    let buttons = gtk::Box::builder().spacing(6).halign(gtk::Align::End).margin_top(4).build();
    let block = gtk::Button::with_label("Block");
    let allow = gtk::Button::builder().label("Allow").css_classes(["suggested-action"]).build();
    buttons.append(&block);
    buttons.append(&allow);
    list.append(&buttons);
    let popover = gtk::Popover::builder().child(&list).position(gtk::PositionType::Bottom).build();
    popover.set_parent(&entry);
    let rect = entry.icon_area(gtk::EntryIconPosition::Primary);
    let rect = if rect.width() > 0 { rect } else { gtk::gdk::Rectangle::new(12, 0, 16, entry.height()) };
    popover.set_pointing_to(Some(&rect));
    SHOWN.with_borrow_mut(|s| *s = Some((id, popover.clone(), held.clone())));
    let answer = {
        let (held, view, origin, permissions) = (held.clone(), view.downgrade(), origin.clone(), permissions.clone());
        move |allowed: bool| {
            let Some(request) = held.borrow_mut().take() else { return };
            if let Some(view) = view.upgrade()
                && request.is_media()
            {
                remember(&view, &origin, &permissions, allowed);
            }
            log::info!("{origin}: {} {:?}", if allowed { "allowed" } else { "blocked" }, permissions);
            if allowed { request.allow() } else { request.block() }
        }
    };
    let (a, p) = (answer.clone(), popover.downgrade());
    allow.connect_clicked(move |_| {
        a(true);
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
    });
    let p = popover.downgrade();
    block.connect_clicked(move |_| {
        answer(false);
        if let Some(p) = p.upgrade() {
            p.popdown();
        }
    });
    popover.connect_closed(move |p| {
        // closed without an answer: not now
        if let Some(r) = held.borrow_mut().take() {
            r.dismiss();
        }
        SHOWN.with_borrow_mut(|s| *s = None);
        let p = p.clone();
        glib::idle_add_local_once(move || {
            p.unparent();
            next();
        });
    });
    popover.popup();
    allow.grab_focus();
}

/// Chromium took a prompt back (the page left).
fn withdrawn(id: u64) {
    let queued = QUEUE.with_borrow_mut(|q| q.iter().position(|(_, r)| r.id == id).and_then(|i| q.remove(i)));
    if let Some((_, r)) = queued {
        return r.forget();
    }
    let shown = SHOWN.with_borrow(|s| s.as_ref().filter(|(i, ..)| *i == id).map(|(_, p, h)| (p.clone(), h.clone())));
    if let Some((popover, held)) = shown {
        if let Some(r) = held.borrow_mut().take() {
            r.forget();
        }
        popover.popdown();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn site_names() {
        assert_eq!(super::site_name("https://www.example.com/a"), "example.com");
        assert_eq!(super::site_name("https://mail.example.com"), "mail.example.com");
        assert_eq!(super::site_name(""), "This page");
    }
}

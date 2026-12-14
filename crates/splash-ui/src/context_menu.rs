//! The page's right-click menu, as in Chrome: what is offered depends on
//! what was clicked (a link, an image, selected text, a text field, or the
//! page itself). Editing goes straight to the page; everything that opens
//! or saves something goes back to the window as a [`Command`].

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use splash_engine::{ContextMenu, MediaKind, WebView};

/// What the window does for a menu item.
pub enum Command {
    NewTab(String),
    NewWindow(String),
    PrivateWindow(String),
    /// Search the web for the words, in a new tab.
    Search(String),
    BookmarkPage,
    SavePage,
}

/// Longest selection quoted in "Search for …".
const QUOTE_CHARS: usize = 24;

fn quote(text: &str) -> String {
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > QUOTE_CHARS {
        format!("{}…", text.chars().take(QUOTE_CHARS).collect::<String>())
    } else {
        text
    }
}

/// Builds the menu for `menu` and shows it at the click. `private`: the
/// page is in a private window (no "Open in Private Window" there, links
/// open as new private tabs anyway).
pub fn show(view: &WebView, menu: &ContextMenu, private: bool, run: Rc<dyn Fn(Command)>) {
    let model = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    let add = |section: &gio::Menu, label: &str, name: &str, enabled: bool, f: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.set_enabled(enabled);
        action.connect_activate(move |_, _| f());
        actions.add_action(&action);
        section.append(Some(label), Some(&format!("ctx.{name}")));
    };
    let v = view.clone();
    let cmd = |c: fn(String) -> Command, arg: String| {
        let run = run.clone();
        Box::new(move || run(c(arg.clone()))) as Box<dyn Fn()>
    };

    if let Some(link) = &menu.link_url {
        let s = gio::Menu::new();
        add(&s, "Open Link in New Tab", "link-tab", true, cmd(Command::NewTab, link.clone()));
        add(&s, "Open Link in New Window", "link-window", true, cmd(Command::NewWindow, link.clone()));
        if !private {
            add(&s, "Open Link in Private Window", "link-private", true, cmd(Command::PrivateWindow, link.clone()));
        }
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let (v1, l1) = (v.clone(), link.clone());
        add(&s, "Save Link As…", "link-save", true, Box::new(move || v1.download_url(&l1)));
        let (v2, l2) = (v.clone(), link.clone());
        add(&s, "Copy Link Address", "link-copy", true, Box::new(move || v2.copy_text(&l2)));
        model.append_section(None, &s);
    }

    if let Some(media) = &menu.media {
        let noun = match media.kind {
            MediaKind::Image => "Image",
            MediaKind::Video => "Video",
            MediaKind::Audio => "Audio",
        };
        let s = gio::Menu::new();
        let src = media.source_url.clone();
        // data: and blob: sources only make sense on their page
        let openable = src.starts_with("http://") || src.starts_with("https://");
        add(&s, &format!("Open {noun} in New Tab"), "media-tab", openable, cmd(Command::NewTab, src.clone()));
        let (v1, s1) = (v.clone(), src.clone());
        add(&s, &format!("Save {noun} As…"), "media-save", true, Box::new(move || v1.download_url(&s1)));
        let (v2, s2) = (v.clone(), src.clone());
        add(&s, &format!("Copy {noun} Address"), "media-copy", openable, Box::new(move || v2.copy_text(&s2)));
        if media.kind == MediaKind::Video {
            let (v3, s3) = (v.clone(), src.clone());
            add(
                &s,
                "Picture-in-Picture",
                "media-pip",
                true,
                Box::new(move || v3.toggle_picture_in_picture(Some(&s3), |_| {})),
            );
        }
        model.append_section(None, &s);
    }

    if menu.editable {
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Undo", "undo", menu.can_undo, Box::new(move || v1.undo()));
        let v1 = v.clone();
        add(&s, "Redo", "redo", menu.can_redo, Box::new(move || v1.redo()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Cut", "cut", menu.can_cut, Box::new(move || v1.cut()));
        let (v1, sel) = (v.clone(), menu.selection.clone());
        add(&s, "Copy", "copy", menu.can_copy, Box::new(move || v1.copy_text(&sel)));
        let v1 = v.clone();
        add(&s, "Paste", "paste", true, Box::new(move || v1.paste()));
        let v1 = v.clone();
        add(&s, "Delete", "delete", menu.can_delete, Box::new(move || v1.delete_selection()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Select All", "select-all", menu.can_select_all, Box::new(move || v1.select_all()));
        model.append_section(None, &s);
    } else if !menu.selection.trim().is_empty() {
        let s = gio::Menu::new();
        let (v1, sel) = (v.clone(), menu.selection.clone());
        add(&s, "Copy", "copy", true, Box::new(move || v1.copy_text(&sel)));
        let label = format!("Search the Web for “{}”", quote(&menu.selection));
        add(&s, &label, "search", true, cmd(Command::Search, menu.selection.clone()));
        model.append_section(None, &s);
    }

    if menu.link_url.is_none() && menu.media.is_none() && !menu.editable && menu.selection.trim().is_empty() {
        let s = gio::Menu::new();
        let v1 = v.clone();
        add(&s, "Back", "back", v.can_go_back(), Box::new(move || v1.go_back()));
        let v1 = v.clone();
        add(&s, "Forward", "forward", v.can_go_forward(), Box::new(move || v1.go_forward()));
        let v1 = v.clone();
        add(&s, "Reload", "reload", true, Box::new(move || v1.reload()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let run1 = run.clone();
        add(&s, "Save Page As…", "save-page", true, Box::new(move || run1(Command::SavePage)));
        let run1 = run.clone();
        add(&s, "Bookmark This Page", "bookmark", true, Box::new(move || run1(Command::BookmarkPage)));
        let v1 = v.clone();
        add(&s, "Select All", "page-select-all", true, Box::new(move || v1.select_all()));
        model.append_section(None, &s);
        let s = gio::Menu::new();
        let page = menu.page_url.clone();
        let viewable = page.starts_with("http://") || page.starts_with("https://") || page.starts_with("file:");
        add(&s, "View Page Source", "source", viewable, cmd(Command::NewTab, format!("view-source:{page}")));
        model.append_section(None, &s);
    }

    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("ctx", Some(&actions));
    popover.set_parent(view);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(menu.x, menu.y, 1, 1)));
    popover.connect_closed(glib::clone!(
        #[weak]
        view,
        move |p| {
            // after the chosen action has run
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
            view.grab_focus();
        }
    ));
    popover.popup();
}

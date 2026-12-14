//! Bookmarks: a list of pages, shared by every window of the process and
//! kept in `$XDG_DATA_HOME/splash-browser/bookmarks.json`.
//!
//! The interface pieces live here too: the star's "Bookmark added" popover,
//! the bookmarks bar under the address bar, and the edit dialog.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

struct Inner {
    path: PathBuf,
    items: RefCell<Vec<Bookmark>>,
    bar: Cell<bool>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

/// The bookmark list. Clones share it.
#[derive(Clone)]
pub struct Bookmarks(Rc<Inner>);

thread_local! {
    static STORE: OnceCell<Bookmarks> = const { OnceCell::new() };
}

/// The process's bookmarks (`SPLASH_BOOKMARKS` names another file, for tests).
pub fn store() -> Bookmarks {
    STORE.with(|s| {
        s.get_or_init(|| {
            let path = std::env::var_os("SPLASH_BOOKMARKS")
                .map(PathBuf::from)
                .unwrap_or_else(|| glib::user_data_dir().join("splash-browser").join("bookmarks.json"));
            Bookmarks::at(&path)
        })
        .clone()
    })
}

impl Bookmarks {
    /// Bookmarks kept in `path` (missing or unreadable: none).
    pub fn at(path: &Path) -> Self {
        let value: Value =
            std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let items = value["bookmarks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|b| {
                        let url = b["url"].as_str()?.to_string();
                        let title = b["title"].as_str().unwrap_or(&url).to_string();
                        Some(Bookmark { title, url })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self(Rc::new(Inner {
            path: path.to_path_buf(),
            items: RefCell::new(items),
            bar: Cell::new(value["show-bar"].as_bool().unwrap_or(false)),
            listeners: RefCell::new(Vec::new()),
        }))
    }

    pub fn items(&self) -> Vec<Bookmark> {
        self.0.items.borrow().clone()
    }

    pub fn find(&self, url: &str) -> Option<Bookmark> {
        self.0.items.borrow().iter().find(|b| b.url == url).cloned()
    }

    pub fn contains(&self, url: &str) -> bool {
        self.find(url).is_some()
    }

    /// Adds `url` at the end, or renames it if it is there.
    pub fn add(&self, title: &str, url: &str) {
        let title = if title.trim().is_empty() { url } else { title.trim() };
        {
            let mut items = self.0.items.borrow_mut();
            match items.iter_mut().find(|b| b.url == url) {
                Some(b) => b.title = title.to_string(),
                None => items.push(Bookmark { title: title.to_string(), url: url.to_string() }),
            }
        }
        self.changed();
    }

    /// Changes the bookmark of `url` (its name and address).
    pub fn update(&self, url: &str, title: &str, new_url: &str) {
        {
            let mut items = self.0.items.borrow_mut();
            let Some(i) = items.iter().position(|b| b.url == url) else { return };
            // the new address may already be a bookmark: keep one
            if new_url != url {
                items.retain(|b| b.url != new_url);
            }
            let i = items.iter().position(|b| b.url == url).unwrap_or(i.min(items.len().saturating_sub(1)));
            if let Some(b) = items.get_mut(i) {
                b.title = if title.trim().is_empty() { new_url.to_string() } else { title.trim().to_string() };
                b.url = new_url.to_string();
            }
        }
        self.changed();
    }

    pub fn remove(&self, url: &str) {
        self.0.items.borrow_mut().retain(|b| b.url != url);
        self.changed();
    }

    pub fn bar_visible(&self) -> bool {
        self.0.bar.get()
    }

    pub fn set_bar_visible(&self, visible: bool) {
        if self.0.bar.replace(visible) != visible {
            self.changed();
        }
    }

    /// `f` runs after every change (from any window).
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.0.listeners.borrow_mut().push(Rc::new(f));
    }

    fn changed(&self) {
        if let Err(e) = self.save() {
            log::warn!("cannot save bookmarks to {}: {e}", self.0.path.display());
        }
        let listeners: Vec<_> = self.0.listeners.borrow().clone();
        for f in listeners {
            f();
        }
    }

    fn save(&self) -> std::io::Result<()> {
        let items: Vec<Value> =
            self.0.items.borrow().iter().map(|b| json!({ "title": b.title, "url": b.url })).collect();
        let text = serde_json::to_string_pretty(&json!({ "show-bar": self.0.bar.get(), "bookmarks": items }))?;
        if let Some(dir) = self.0.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.0.path.with_extension("tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.0.path)
    }
}

// ---- interface -------------------------------------------------------------

/// Where a bookmark opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Here,
    NewTab,
    NewWindow,
    PrivateWindow,
}

pub type Open = Rc<dyn Fn(&str, Target)>;

/// The star's popover: "Bookmark Added" with the name to edit, or "Edit
/// Bookmark" when the page already was one. `rect` is where it points in
/// `parent`.
pub fn star_popover(parent: &impl IsA<gtk::Widget>, rect: gdk::Rectangle, url: &str, title: &str) {
    let marks = store();
    let added = !marks.contains(url);
    if added {
        marks.add(title, url);
    }
    let name = gtk::Entry::builder().text(marks.find(url).map(|b| b.title).unwrap_or_default()).build();
    let heading = gtk::Label::builder()
        .label(if added { "Bookmark Added" } else { "Edit Bookmark" })
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let remove = gtk::Button::with_label("Remove");
    let done = gtk::Button::builder().label("Done").css_classes(["suggested-action"]).build();
    let buttons = gtk::Box::builder().spacing(6).halign(gtk::Align::End).build();
    buttons.append(&remove);
    buttons.append(&done);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .width_request(300)
        .build();
    content.append(&heading);
    content.append(&name);
    content.append(&buttons);
    let popover = gtk::Popover::builder().child(&content).build();
    popover.set_parent(parent);
    popover.set_pointing_to(Some(&rect));

    let url = url.to_string();
    let removed = Rc::new(Cell::new(false));
    let (p, r, u) = (popover.clone(), removed.clone(), url.clone());
    remove.connect_clicked(move |_| {
        r.set(true);
        store().remove(&u);
        p.popdown();
    });
    let p = popover.clone();
    done.connect_clicked(move |_| p.popdown());
    let p = popover.clone();
    name.connect_activate(move |_| p.popdown());
    popover.connect_closed(move |p| {
        if !removed.get() {
            let store = store();
            if store.contains(&url) {
                store.add(&name.text(), &url);
            }
        }
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.popup();
    content.grab_focus();
}

/// A dialog to change a bookmark's name and address.
pub fn edit_dialog(parent: &impl IsA<gtk::Widget>, url: &str) {
    let Some(bookmark) = store().find(url) else { return };
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let name = adw::EntryRow::builder().title("Name").text(&bookmark.title).build();
    let address = adw::EntryRow::builder().title("Address").text(&bookmark.url).build();
    list.append(&name);
    list.append(&address);
    let dialog = adw::AlertDialog::builder().heading("Edit Bookmark").extra_child(&list).build();
    dialog.add_responses(&[("cancel", "Cancel"), ("save", "Save")]);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("save"));
    dialog.set_close_response("cancel");
    let old = bookmark.url.clone();
    dialog.connect_response(Some("save"), move |_, _| {
        let new_url = address.text().trim().to_string();
        if !new_url.is_empty() {
            store().update(&old, &name.text(), &new_url);
        }
    });
    dialog.present(Some(parent));
}

/// The bookmarks bar: a row of buttons under the address bar, shown when
/// the user turned it on (Ctrl+Shift+B, as in Chrome).
pub fn bar(open: Open, private: bool) -> gtk::Widget {
    let row = gtk::Box::builder().spacing(2).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&row)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .css_classes(["toolbar", "bookmarks-bar"])
        .build();
    let fill = {
        let row = row.clone();
        let scroller = scroller.clone();
        move || {
            while let Some(child) = row.first_child() {
                row.remove(&child);
            }
            let store = store();
            scroller.set_visible(store.bar_visible());
            let items = store.items();
            if items.is_empty() {
                let hint = gtk::Label::builder()
                    .label("Bookmark pages with the star in the address bar")
                    .css_classes(["dim-label"])
                    .margin_start(6)
                    .build();
                row.append(&hint);
            }
            for b in items {
                row.append(&bar_button(&b, open.clone(), private));
            }
        }
    };
    fill();
    store().connect_changed(fill);
    scroller.upcast()
}

fn bar_button(b: &Bookmark, open: Open, private: bool) -> gtk::Button {
    let label = gtk::Label::builder()
        .label(&b.title)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(24)
        .build();
    let button =
        gtk::Button::builder().child(&label).tooltip_text(&b.url).css_classes(["flat"]).build();
    let (o, url) = (open.clone(), b.url.clone());
    button.connect_clicked(move |_| o(&url, Target::Here));
    // middle click: a new tab; right click: the bookmark's menu
    let click = gtk::GestureClick::builder().button(0).build();
    let url = b.url.clone();
    click.connect_pressed(move |g, _, x, y| {
        let Some(button) = g.widget() else { return };
        match g.current_button() {
            2 => {
                g.set_state(gtk::EventSequenceState::Claimed);
                open(&url, Target::NewTab);
            }
            3 => {
                g.set_state(gtk::EventSequenceState::Claimed);
                bookmark_menu(&button, x, y, &url, open.clone(), private);
            }
            _ => {}
        }
    });
    button.add_controller(click);
    button
}

fn bookmark_menu(button: &gtk::Widget, x: f64, y: f64, url: &str, open: Open, private: bool) {
    let model = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    let add = |section: &gio::Menu, label: &str, name: &str, f: Box<dyn Fn()>| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| f());
        actions.add_action(&action);
        section.append(Some(label), Some(&format!("bm.{name}")));
    };
    let s = gio::Menu::new();
    for (label, name, target) in [
        ("Open in New Tab", "tab", Target::NewTab),
        ("Open in New Window", "window", Target::NewWindow),
        ("Open in Private Window", "private", Target::PrivateWindow),
    ] {
        if private && target == Target::PrivateWindow {
            continue;
        }
        let (o, u) = (open.clone(), url.to_string());
        add(&s, label, name, Box::new(move || o(&u, target)));
    }
    model.append_section(None, &s);
    let s = gio::Menu::new();
    let (b, u) = (button.clone(), url.to_string());
    add(&s, "Edit…", "edit", Box::new(move || edit_dialog(&b, &u)));
    let u = url.to_string();
    add(&s, "Delete", "delete", Box::new(move || store().remove(&u)));
    model.append_section(None, &s);

    let popover = gtk::PopoverMenu::from_model(Some(&model));
    popover.insert_action_group("bm", Some(&actions));
    popover.set_parent(button);
    popover.set_has_arrow(false);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.popup();
}

/// Bookmarks listed in the main menu (win.open-bookmark with the address).
pub fn fill_menu(menu: &gio::Menu) {
    menu.remove_all();
    let actions = gio::Menu::new();
    actions.append(Some("Bookmark This Page"), Some("win.bookmark-page"));
    actions.append(Some("Show Bookmarks Bar"), Some("win.bookmarks-bar"));
    menu.append_section(None, &actions);
    let list = gio::Menu::new();
    for b in store().items() {
        let item = gio::MenuItem::new(Some(&b.title.replace('_', "__")), None);
        item.set_action_and_target_value(Some("win.open-bookmark"), Some(&b.url.to_variant()));
        list.append_item(&item);
    }
    menu.append_section(None, &list);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("splash-bookmarks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("bookmarks.json")
    }

    #[test]
    fn keeps_and_reloads() {
        let path = temp("reload");
        let b = Bookmarks::at(&path);
        assert!(b.items().is_empty());
        b.add("Example", "https://example.com/");
        b.add("", "https://two.example/");
        b.add("Example Domain", "https://example.com/"); // renames, no duplicate
        b.set_bar_visible(true);
        let again = Bookmarks::at(&path);
        assert_eq!(
            again.items(),
            vec![
                Bookmark { title: "Example Domain".into(), url: "https://example.com/".into() },
                Bookmark { title: "https://two.example/".into(), url: "https://two.example/".into() },
            ]
        );
        assert!(again.bar_visible());
        again.remove("https://example.com/");
        assert!(!Bookmarks::at(&path).contains("https://example.com/"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn edits_without_duplicates() {
        let path = temp("edit");
        let b = Bookmarks::at(&path);
        b.add("A", "https://a.example/");
        b.add("B", "https://b.example/");
        b.update("https://a.example/", "Renamed", "https://b.example/");
        assert_eq!(b.items(), vec![Bookmark { title: "Renamed".into(), url: "https://b.example/".into() }]);
        let changes = Rc::new(Cell::new(0));
        let c = changes.clone();
        b.connect_changed(move || c.set(c.get() + 1));
        b.remove("https://b.example/");
        assert_eq!(changes.get(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn unreadable_file_means_none() {
        let path = temp("bad");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not json").unwrap();
        assert!(Bookmarks::at(&path).items().is_empty());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

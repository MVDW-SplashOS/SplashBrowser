//! Browsing history: one entry per address (title, visits, last visit),
//! newest first, in `$XDG_DATA_HOME/splash-browser/history.json`
//! (`SPLASH_HISTORY` names another file, for tests). Private windows add
//! nothing. The address bar's suggestions come from here (see omnibox.rs).

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};

use crate::favicons;

/// Kept at most; the oldest go.
const LIMIT: usize = 20_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub url: String,
    pub title: String,
    pub visits: u32,
    /// Unix time, seconds.
    pub last: i64,
}

impl Entry {
    /// The title, or the address when the page had none.
    pub fn label(&self) -> &str {
        if self.title.is_empty() { &self.url } else { &self.title }
    }
}

struct Inner {
    path: PathBuf,
    entries: RefCell<Vec<Entry>>,
    save_pending: std::cell::Cell<bool>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

/// The history. Clones share it.
#[derive(Clone)]
pub struct History(Rc<Inner>);

thread_local! {
    static STORE: OnceCell<History> = const { OnceCell::new() };
}

pub fn store() -> History {
    STORE.with(|s| {
        s.get_or_init(|| {
            let path = std::env::var_os("SPLASH_HISTORY")
                .map(PathBuf::from)
                .unwrap_or_else(|| glib::user_data_dir().join("splash-browser").join("history.json"));
            History::at(&path)
        })
        .clone()
    })
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Pages worth remembering: web pages and files, not blank or inner pages.
fn worth_keeping(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("file://")
}

impl History {
    pub fn at(path: &Path) -> Self {
        let value: Value =
            std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let mut entries: Vec<Entry> = value["entries"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| {
                        Some(Entry {
                            url: e["url"].as_str()?.to_string(),
                            title: e["title"].as_str().unwrap_or_default().to_string(),
                            visits: e["visits"].as_u64().unwrap_or(1).min(u32::MAX as u64) as u32,
                            last: e["last"].as_i64().unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        entries.sort_by_key(|e| std::cmp::Reverse(e.last));
        Self(Rc::new(Inner {
            path: path.to_path_buf(),
            entries: RefCell::new(entries),
            save_pending: Default::default(),
            listeners: RefCell::new(Vec::new()),
        }))
    }

    /// Newest first.
    pub fn entries(&self) -> Vec<Entry> {
        self.0.entries.borrow().clone()
    }

    /// A visit to `url` (now).
    pub fn record(&self, url: &str, title: &str) {
        self.record_at(url, title, now());
    }

    fn record_at(&self, url: &str, title: &str, when: i64) {
        if !worth_keeping(url) {
            return;
        }
        {
            let mut entries = self.0.entries.borrow_mut();
            let mut entry = match entries.iter().position(|e| e.url == url) {
                Some(i) => entries.remove(i),
                None => Entry { url: url.to_string(), title: String::new(), visits: 0, last: when },
            };
            entry.visits = entry.visits.saturating_add(1);
            entry.last = when;
            if !title.is_empty() {
                entry.title = title.to_string();
            }
            // newest first
            let at = entries.iter().position(|e| e.last <= when).unwrap_or(entries.len());
            entries.insert(at, entry);
            entries.truncate(LIMIT);
        }
        self.changed();
    }

    /// The page at `url` got its title.
    pub fn set_title(&self, url: &str, title: &str) {
        if title.is_empty() {
            return;
        }
        let changed = {
            let mut entries = self.0.entries.borrow_mut();
            match entries.iter_mut().find(|e| e.url == url) {
                Some(e) if e.title != title => {
                    e.title = title.to_string();
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.changed();
        }
    }

    pub fn remove(&self, url: &str) {
        self.0.entries.borrow_mut().retain(|e| e.url != url);
        self.changed();
    }

    /// Forgets visits since `since` (Unix time); 0: all of it.
    pub fn clear_since(&self, since: i64) {
        self.0.entries.borrow_mut().retain(|e| e.last < since);
        self.changed();
    }

    /// Entries matching every word of `query` (in the address or title),
    /// best first: addresses that start with what was typed, then by how
    /// often and how lately they were visited.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Entry> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let typed = query.trim().to_lowercase();
        let now = now();
        let mut found: Vec<(f64, &Entry)> = Vec::new();
        let entries = self.0.entries.borrow();
        for e in entries.iter() {
            let url = e.url.to_lowercase();
            let title = e.title.to_lowercase();
            if !words.iter().all(|w| url.contains(w.as_str()) || title.contains(w.as_str())) {
                continue;
            }
            let days = (now - e.last).max(0) as f64 / 86_400.0;
            let mut score = (1.0 + e.visits as f64).ln() + 2.0 / (1.0 + days);
            if bare(&url).starts_with(&typed) {
                score += 10.0;
                // the site itself before its pages
                score += 2.0 / (1.0 + bare(&url).trim_end_matches('/').matches('/').count() as f64);
            } else if title.starts_with(&typed) {
                score += 3.0;
            }
            found.push((score, e));
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found.into_iter().take(limit).map(|(_, e)| e.clone()).collect()
    }

    /// Completes `typed` to the address of a visited site, Chrome's way:
    /// "yout" → "youtube.com/". `None` when no site starts with it.
    pub fn complete(&self, typed: &str) -> Option<String> {
        let t = typed.to_lowercase();
        if t.is_empty() || t.contains(char::is_whitespace) {
            return None;
        }
        let entries = self.0.entries.borrow();
        let mut best: Option<(u32, String)> = None;
        for e in entries.iter() {
            let b = bare(&e.url);
            let Some(host_end) = b.find('/').or(Some(b.len())) else { continue };
            // complete to the site, or to the page when more was typed
            let candidate = if t.len() <= host_end { format!("{}/", &b[..host_end]) } else { b.to_string() };
            if candidate.to_lowercase().starts_with(&t) && candidate.len() > t.len() {
                let visits =
                    entries.iter().filter(|x| bare(&x.url).starts_with(candidate.trim_end_matches('/'))).count();
                if best.as_ref().is_none_or(|(v, _)| (visits as u32) > *v) {
                    best = Some((visits as u32, candidate));
                }
            }
        }
        best.map(|(_, c)| format!("{typed}{}", &c[typed.len()..]))
    }

    /// Tells the listeners to look again (history itself unchanged).
    pub fn touch(&self) {
        let listeners: Vec<_> = self.0.listeners.borrow().clone();
        for f in listeners {
            f();
        }
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.0.listeners.borrow_mut().push(Rc::new(f));
    }

    fn changed(&self) {
        let listeners: Vec<_> = self.0.listeners.borrow().clone();
        for f in listeners {
            f();
        }
        // written a moment later: page loads come in bursts
        if !self.0.save_pending.replace(true) {
            let this = self.clone();
            glib::timeout_add_local_once(Duration::from_secs(2), move || {
                this.0.save_pending.set(false);
                this.save();
            });
        }
    }

    pub fn save(&self) {
        let entries: Vec<Value> = self
            .0
            .entries
            .borrow()
            .iter()
            .map(|e| json!({"url": e.url, "title": e.title, "visits": e.visits, "last": e.last}))
            .collect();
        let text = serde_json::to_string(&json!({ "entries": entries })).unwrap_or_default();
        if let Some(dir) = self.0.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.0.path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &self.0.path)).is_err() {
            log::warn!("cannot write {}", self.0.path.display());
        }
    }
}

/// An address without its scheme and "www.".
pub fn bare(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.strip_prefix("www.").unwrap_or(rest)
}

// ---- the History dialog ----------------------------------------------------

/// Shown at most; search to find older pages.
const SHOWN: usize = 500;

/// The History dialog: pages by day, a search, and Clear History. `open`
/// loads an address.
pub fn show(parent: &impl IsA<gtk::Widget>, open: Rc<dyn Fn(&str)>) {
    let history = store();
    let search = gtk::SearchEntry::builder().placeholder_text("Search History").hexpand(true).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let empty = adw::StatusPage::builder()
        .icon_name("document-open-recent-symbolic")
        .title("No History")
        .description("Pages you visit are listed here")
        .vexpand(true)
        .build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    content.append(&list);
    let scroller = gtk::ScrolledWindow::builder()
        .child(
            &adw::Clamp::builder()
                .child(&content)
                .maximum_size(720)
                .margin_top(12)
                .margin_bottom(12)
                .margin_start(12)
                .margin_end(12)
                .build(),
        )
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));

    let clear = gtk::Button::builder().label("Clear History…").css_classes(["destructive-action"]).build();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&search));
    header.pack_end(&clear);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&stack));
    let dialog = adw::Dialog::builder().title("History").content_width(760).content_height(640).child(&view).build();

    let fill: Rc<dyn Fn()> = {
        let (list, search, stack, dialog) = (list.clone(), search.clone(), stack.clone(), dialog.downgrade());
        Rc::new(move || {
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            let query = search.text().to_string();
            let entries = if query.trim().is_empty() {
                history.entries().into_iter().take(SHOWN).collect()
            } else {
                let mut e = history.search(&query, SHOWN);
                e.sort_by_key(|e| std::cmp::Reverse(e.last));
                e
            };
            stack.set_visible_child_name(if entries.is_empty() { "empty" } else { "list" });
            let mut day = String::new();
            for e in entries {
                let when = glib::DateTime::from_unix_local(e.last).ok();
                let this_day = when.as_ref().map(day_label).unwrap_or_default();
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(e.label()).as_str())
                    .subtitle(glib::markup_escape_text(bare(&e.url)).as_str())
                    .subtitle_lines(1)
                    .title_lines(1)
                    .activatable(true)
                    .build();
                if this_day != day {
                    // a day's header goes on its first row
                    day = this_day.clone();
                    let label = gtk::Label::builder().label(&this_day).xalign(0.0).css_classes(["heading"]).build();
                    let header_row =
                        gtk::ListBoxRow::builder().child(&label).activatable(false).selectable(false).build();
                    label.set_margin_top(12);
                    label.set_margin_bottom(6);
                    label.set_margin_start(6);
                    header_row.add_css_class("history-day");
                    list.append(&header_row);
                }
                row.add_prefix(&favicons::image(&e.url));
                let time = when.and_then(|w| w.format("%H:%M").ok()).map(|t| t.to_string()).unwrap_or_default();
                row.add_suffix(&gtk::Label::builder().label(&time).css_classes(["dim-label", "numeric"]).build());
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text("Remove from History")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let url = e.url.clone();
                remove.connect_clicked(move |_| store().remove(&url));
                row.add_suffix(&remove);
                let (url, open, dialog) = (e.url.clone(), open.clone(), dialog.clone());
                row.connect_activated(move |_| {
                    open(&url);
                    if let Some(d) = dialog.upgrade() {
                        d.close();
                    }
                });
                list.append(&row);
            }
        })
    };
    fill();
    let f = fill.clone();
    search.connect_search_changed(move |_| f());
    // a list of rows with day headers: no boxed look for headers
    list.remove_css_class("boxed-list");
    list.add_css_class("navigation-sidebar");
    let f = Rc::downgrade(&fill);
    // (the dialog keeps the closure; once it is gone this does nothing)
    store().connect_changed(move || {
        if let Some(f) = f.upgrade() {
            f();
        }
    });
    // the closure lives as long as the dialog
    dialog.connect_closed(move |_| {
        let _ = &fill;
    });
    clear.connect_clicked(clear_dialog);
    dialog.present(Some(parent));
    search.grab_focus();
}

fn day_label(when: &glib::DateTime) -> String {
    let today = glib::DateTime::now_local().ok();
    let date = |d: &glib::DateTime| (d.year(), d.day_of_year());
    if let Some(today) = today {
        if date(when) == date(&today) {
            return "Today".into();
        }
        if today.add_days(-1).is_ok_and(|y| date(when) == date(&y)) {
            return "Yesterday".into();
        }
    }
    when.format("%A %-d %B %Y").map(|s| s.to_string()).unwrap_or_default()
}

/// Asks how much to forget, then does.
fn clear_dialog(parent: &gtk::Button) {
    let dialog = adw::AlertDialog::builder()
        .heading("Clear History?")
        .body("Choose how much of the list of visited pages to forget. Cookies and other site data stay.")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("hour", "Last Hour");
    dialog.add_response("day", "Last Day");
    dialog.add_response("all", "Everything");
    dialog.set_response_appearance("all", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, |_, response| {
        let since = match response {
            "hour" => now() - 3600,
            "day" => now() - 86_400,
            "all" => 0,
            _ => return,
        };
        store().clear_since(since);
    });
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "splash-history-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("history.json")
    }

    #[test]
    fn records_searches_and_completes() {
        let path = temp();
        let h = History::at(&path);
        h.record_at("about:blank", "", 1);
        h.record_at("https://www.youtube.com/", "YouTube", 100);
        h.record_at("https://www.youtube.com/watch?v=x", "A video", 200);
        h.record_at("https://github.com/rust-lang/rust", "Rust", 150);
        h.record_at("https://www.youtube.com/", "YouTube", 300);
        let e = h.entries();
        assert_eq!(e.len(), 3);
        assert_eq!((e[0].url.as_str(), e[0].visits), ("https://www.youtube.com/", 2));
        assert_eq!(h.search("yout", 5)[0].url, "https://www.youtube.com/");
        assert_eq!(h.search("rust lang", 5).len(), 1);
        assert_eq!(h.search("video", 5)[0].title, "A video");
        assert_eq!(h.complete("yout").as_deref(), Some("youtube.com/"));
        assert_eq!(h.complete("YouT").as_deref(), Some("YouTube.com/"));
        assert_eq!(h.complete("github.com/r").as_deref(), Some("github.com/rust-lang/rust"));
        assert_eq!(h.complete("nothing"), None);
        assert_eq!(h.complete("youtube.com/"), Some("youtube.com/watch?v=x".into()));
        h.set_title("https://github.com/rust-lang/rust", "rust-lang/rust");
        h.save();
        let again = History::at(&path);
        assert_eq!(again.entries(), h.entries());
        again.clear_since(250);
        assert_eq!(again.entries().len(), 2);
        assert!(again.entries().iter().all(|e| e.last < 250));
        again.remove("https://www.youtube.com/");
        again.clear_since(0);
        assert!(again.entries().is_empty());
    }
}

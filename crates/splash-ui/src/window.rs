//! A browser window: header bar, tab bar, and one WebView per tab.
//!
//!   AdwApplicationWindow
//!     AdwToolbarView
//!       GtkWindowHandle  AdwTabBar (tabs, [new tab])  [window buttons]
//!       GtkBox        [back] [forward] [reload]  (address)  [menu]
//!       AdwTabView    one splash_engine::WebView per page
//!
//! Tabs on top, in the title bar, as in Chrome: they stay shown with one tab.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use adw::prelude::*;
use gtk::{gio, glib};
use splash_engine::WebView;

use crate::prefs::{self, Prefs};
use crate::{address, downloads, ui};

/// Stable for the life of the tab and unique in the process (the extension
/// tiers in the plan key on it). Never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

impl TabId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        TabId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

const NEW_TAB_TITLE: &str = "New Tab";

struct Tab {
    id: TabId,
    page: adw::TabPage,
    view: WebView,
}

struct Inner {
    window: adw::ApplicationWindow,
    tab_view: adw::TabView,
    entry: gtk::Entry,
    back: gtk::Button,
    forward: gtk::Button,
    reload: gtk::Button,
    tabs: RefCell<Vec<Tab>>,
    prefs: Prefs,
    /// The window waits for every page to close before it goes away.
    closing: Cell<bool>,
}

pub struct BrowserWindow {
    pub window: adw::ApplicationWindow,
    inner: Rc<Inner>,
}

impl BrowserWindow {
    pub fn new(app: &adw::Application, prefs: &Prefs) -> Self {
        let back = ui::icon_button("go-previous-symbolic", "Back");
        let forward = ui::icon_button("go-next-symbolic", "Forward");
        let reload = ui::icon_button("view-refresh-symbolic", "Reload");
        let new_tab = ui::icon_button("tab-new-symbolic", "New Tab");
        new_tab.set_action_name(Some("win.new-tab"));
        let entry = gtk::Entry::builder()
            .hexpand(true)
            .max_width_chars(80)
            .placeholder_text("Search or enter address")
            .input_purpose(gtk::InputPurpose::Url)
            .build();

        let nav = gtk::Box::builder().spacing(6).css_classes(["toolbar"]).build();
        nav.append(&back);
        nav.append(&forward);
        nav.append(&reload);
        nav.append(&entry);
        let menu = gio::Menu::new();
        let page = gio::Menu::new();
        page.append(Some("Save Page…"), Some("win.save-page"));
        page.append(Some("Downloads"), Some("win.downloads"));
        menu.append_section(None, &page);
        let rest = gio::Menu::new();
        rest.append(Some("Settings"), Some("win.settings"));
        menu.append_section(None, &rest);
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main Menu")
            .menu_model(&menu)
            .primary(true)
            .build();
        nav.append(&menu_button);

        let tab_view = adw::TabView::new();
        let tab_bar = adw::TabBar::builder()
            .view(&tab_view)
            .autohide(false)
            .expand_tabs(false)
            .hexpand(true)
            .end_action_widget(&new_tab)
            .build();
        // The title bar is the tab strip, from the left edge to the window
        // buttons (an AdwHeaderBar would center it as a title).
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        strip.append(&gtk::WindowControls::new(gtk::PackType::Start));
        strip.append(&tab_bar);
        let end_controls = gtk::WindowControls::new(gtk::PackType::End);
        end_controls.set_margin_end(6);
        strip.append(&end_controls);
        let header = gtk::WindowHandle::builder().child(&strip).build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&nav);
        toolbar.set_content(Some(&tab_view));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Browser")
            .default_width(1280)
            .default_height(800)
            .content(&toolbar)
            .build();

        let inner = Rc::new(Inner {
            window: window.clone(),
            tab_view,
            entry,
            back,
            forward,
            reload,
            tabs: RefCell::new(Vec::new()),
            prefs: prefs.clone(),
            closing: Cell::new(false),
        });
        inner.connect(app);
        Self { window, inner }
    }

    /// Opens `uri` in a new tab and returns its id.
    pub fn open_tab(&self, uri: &str, select: bool) -> TabId {
        self.inner.add_tab(uri, select)
    }

    pub fn tab_ids(&self) -> Vec<TabId> {
        self.inner.tabs.borrow().iter().map(|t| t.id).collect()
    }

    /// The WebView of a tab (tests and future extension APIs).
    pub fn view(&self, id: TabId) -> Option<WebView> {
        self.inner.tabs.borrow().iter().find(|t| t.id == id).map(|t| t.view.clone())
    }
}

impl Inner {
    fn connect(self: &Rc<Self>, app: &adw::Application) {
        let w = &self.window;
        let this = Rc::downgrade(self);
        let with = move |f: fn(&Rc<Inner>)| {
            let this = this.clone();
            move || {
                if let Some(this) = this.upgrade() {
                    f(&this)
                }
            }
        };
        ui::action(
            app,
            w,
            "win",
            "new-tab",
            &["<Control>t"],
            with(|s| {
                s.add_tab(&s.prefs.start_page(), true);
                s.focus_address();
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "close-tab",
            &["<Control>w"],
            with(|s| {
                if let Some(page) = s.tab_view.selected_page() {
                    s.tab_view.close_page(&page);
                }
            }),
        );
        // the page, or the video on it (SplashOS Downloads)
        ui::action(
            app,
            w,
            "win",
            "save-page",
            &["<Control>s"],
            with(|s| {
                if let Some(v) = s.current() {
                    downloads::save_page(s.window.upcast_ref(), &v)
                }
            }),
        );
        ui::action(app, w, "win", "downloads", &["<Control><Shift>y"], downloads::show_manager);
        // the browser's settings are a page of SplashOS Settings
        ui::action(app, w, "win", "settings", &["<Control>comma"], prefs::open_in_settings);
        ui::action(app, w, "win", "focus-address", &["<Control>l", "F6"], with(|s| s.focus_address()));
        ui::action(
            app,
            w,
            "win",
            "reload",
            &["<Control>r", "F5"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.reload()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "back",
            &["<Alt>Left"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.go_back()
                }
            }),
        );
        ui::action(
            app,
            w,
            "win",
            "forward",
            &["<Alt>Right"],
            with(|s| {
                if let Some(v) = s.current() {
                    v.go_forward()
                }
            }),
        );

        self.back.set_action_name(Some("win.back"));
        self.forward.set_action_name(Some("win.forward"));
        let this = Rc::downgrade(self);
        self.reload.connect_clicked(move |_| {
            let Some(view) = this.upgrade().and_then(|s| s.current()) else { return };
            if view.is_loading() { view.stop_loading() } else { view.reload() }
        });

        let this = Rc::downgrade(self);
        self.entry.connect_activate(move |entry| {
            let Some(this) = this.upgrade() else { return };
            let Some(uri) = address::to_uri(&entry.text(), &this.prefs.search_template()) else { return };
            match this.current() {
                Some(view) => {
                    view.load_uri(&uri);
                    view.grab_focus();
                }
                None => {
                    this.add_tab(&uri, true);
                }
            }
        });

        let this = Rc::downgrade(self);
        self.tab_view.connect_selected_page_notify(move |_| {
            if let Some(this) = this.upgrade() {
                this.sync_header();
                if let Some(view) = this.current() {
                    view.grab_focus();
                }
            }
        });

        let this = Rc::downgrade(self);
        self.tab_view.connect_close_page(move |_, page| {
            let Some(this) = this.upgrade() else { return glib::Propagation::Proceed };
            match this.tab_for_page(page) {
                // Finished in on_view_closed once CEF has closed the browser.
                Some(view) => {
                    view.close();
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });

        let this = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(this) = this.upgrade() else { return glib::Propagation::Proceed };
            if this.tabs.borrow().is_empty() {
                return glib::Propagation::Proceed;
            }
            this.closing.set(true);
            let pages: Vec<adw::TabPage> = this.tabs.borrow().iter().map(|t| t.page.clone()).collect();
            for page in pages {
                this.tab_view.close_page(&page);
            }
            glib::Propagation::Stop
        });
    }

    fn add_tab(self: &Rc<Self>, uri: &str, select: bool) -> TabId {
        let id = TabId::next();
        let view = WebView::new();
        let page = self.tab_view.append(&view);
        page.set_title(NEW_TAB_TITLE);
        self.tabs.borrow_mut().push(Tab { id, page: page.clone(), view: view.clone() });

        let this = Rc::downgrade(self);
        view.connect_title_notify(glib::clone!(
            #[weak]
            page,
            move |view| {
                let title = view.title();
                page.set_title(if title.is_empty() { NEW_TAB_TITLE } else { &title });
                if let Some(this) = this.upgrade() {
                    this.sync_header_if(view);
                }
            }
        ));
        for prop in ["uri", "is-loading", "can-go-back", "can-go-forward"] {
            let this = Rc::downgrade(self);
            view.connect_notify_local(
                Some(prop),
                glib::clone!(
                    #[weak]
                    page,
                    move |view, _| {
                        page.set_loading(view.is_loading());
                        if let Some(this) = this.upgrade() {
                            this.sync_header_if(view);
                        }
                    }
                ),
            );
        }
        let this = Rc::downgrade(self);
        view.connect_new_tab_requested(move |_, uri| {
            if let Some(this) = this.upgrade() {
                this.add_tab(uri, true);
            }
        });
        let this = Rc::downgrade(self);
        view.connect_closed(move |view| {
            let Some(this) = this.upgrade() else { return };
            // Defer: `closed` may fire from inside the close-page handler.
            let view = view.clone();
            glib::idle_add_local_once(move || this.on_view_closed(&view));
        });

        view.load_uri(uri);
        if select {
            self.tab_view.set_selected_page(&page);
        }
        id
    }

    fn on_view_closed(&self, view: &WebView) {
        let tab = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(i) = tabs.iter().position(|t| &t.view == view) else { return };
            tabs.remove(i)
        };
        self.tab_view.close_page_finish(&tab.page, true);
        // Closing the last tab closes the window, as in other browsers.
        if self.tabs.borrow().is_empty() {
            self.window.destroy();
        }
    }

    fn tab_for_page(&self, page: &adw::TabPage) -> Option<WebView> {
        self.tabs.borrow().iter().find(|t| &t.page == page).map(|t| t.view.clone())
    }

    fn current(&self) -> Option<WebView> {
        self.tab_view.selected_page().and_then(|p| self.tab_for_page(&p))
    }

    fn focus_address(&self) {
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    fn sync_header_if(&self, view: &WebView) {
        if self.current().as_ref() == Some(view) {
            self.sync_header();
        }
    }

    fn sync_header(&self) {
        let Some(view) = self.current() else {
            self.window.set_title(Some("Browser"));
            return;
        };
        let title = view.title();
        self.window.set_title(Some(if title.is_empty() { "Browser" } else { &title }));
        // Don't overwrite what the user is typing.
        if !self.entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            let uri = view.uri();
            self.entry.set_text(if uri == "about:blank" { "" } else { &uri });
        }
        self.back.set_sensitive(view.can_go_back());
        self.forward.set_sensitive(view.can_go_forward());
        let (icon, tip) =
            if view.is_loading() { ("process-stop-symbolic", "Stop") } else { ("view-refresh-symbolic", "Reload") };
        self.reload.set_icon_name(icon);
        self.reload.set_tooltip_text(Some(tip));
    }
}

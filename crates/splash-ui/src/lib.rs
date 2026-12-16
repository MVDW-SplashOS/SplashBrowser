//! SplashBrowser's interface. Knows nothing about CEF: pages are
//! `splash_engine::WebView` widgets.

pub mod address;
pub mod bookmarks;
mod context_menu;
pub mod downloads;
mod error_page;
mod extension_host;
pub mod extensions;
mod favicons;
pub mod history;
mod new_tab_page;
mod omnibox;
pub mod prefs;
mod side_panel;
mod site_info;
mod tab_groups;
mod tor_page;
// The shared SplashOS template (same file in every app): keep it verbatim.
#[rustfmt::skip]
pub mod ui;
pub mod widevine;
mod window;

pub use extension_host::init as init_extension_host;
pub use window::{
    BrowserWindow, OPEN_WINDOW, Session, TabId, open_window, set_empty_window_factory, style_private_windows,
};

pub const APP_ID: &str = "com.splashos.Browser";

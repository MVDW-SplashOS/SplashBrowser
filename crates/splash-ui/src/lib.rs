//! SplashBrowser's interface. Knows nothing about CEF: pages are
//! `splash_engine::WebView` widgets.

pub mod address;
pub mod bookmarks;
pub mod extensions;
mod favicons;
mod tab_groups;
mod context_menu;
pub mod downloads;
pub mod prefs;
// The shared SplashOS template (same file in every app): keep it verbatim.
#[rustfmt::skip]
pub mod ui;
mod window;

pub use window::{BrowserWindow, OPEN_WINDOW, TabId, open_window, style_private_windows};

pub const APP_ID: &str = "com.splashos.Browser";

//! Surf was called SplashBrowser (`com.splashos.Browser`, folders named
//! `splash-browser`). On the first start of Surf its profile, data, cache
//! and settings move to Surf's names, so nothing is lost. Chromium must not
//! have them open: when the old browser still runs, Surf asks the user to
//! close it and stops.

use std::path::{Path, PathBuf};

use gtk::glib::prelude::*;
use gtk::{gio, glib};

const OLD_ID: &str = "com.splashos.Browser";
const OLD_DIR: &str = "splash-browser";
const NEW_DIR: &str = "surf-browser";

/// What moves where: (from, to).
fn moves() -> Vec<(PathBuf, PathBuf)> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")));
    let mut bases = vec![glib::user_data_dir(), glib::user_cache_dir()];
    bases.extend(state);
    let mut m: Vec<(PathBuf, PathBuf)> = bases.into_iter().map(|b| (b.join(OLD_DIR), b.join(NEW_DIR))).collect();
    let settings = glib::user_config_dir().join("splashos/settings");
    m.push((settings.join(format!("{OLD_ID}.json")), settings.join(format!("{}.json", surf_ui::APP_ID))));
    m
}

/// Whether the old browser runs (it owns its D-Bus name).
fn old_browser_running() -> bool {
    let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
        return false;
    };
    conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(OLD_ID,).to_variant()),
        Some(glib::VariantTy::new("(b)").expect("a type")),
        gio::DBusCallFlags::NONE,
        2000,
        None::<&gio::Cancellable>,
    )
    .ok()
    .and_then(|v| v.get::<(bool,)>())
    .is_some_and(|(b,)| b)
}

/// Moves what the old browser left. Err: the old browser runs, try again
/// after closing it.
pub fn from_splash() -> Result<(), String> {
    let todo: Vec<(PathBuf, PathBuf)> =
        moves().into_iter().filter(|(from, to)| from.exists() && !to.exists()).collect();
    if todo.is_empty() {
        return Ok(());
    }
    if old_browser_running() {
        return Err("Close the old Browser first: Surf takes over its profile, bookmarks and settings.".into());
    }
    for (from, to) in &todo {
        if let Err(e) = std::fs::rename(from, to) {
            eprintln!("surf-browser: cannot move {} to {}: {e}", from.display(), to.display());
        } else {
            eprintln!("surf-browser: moved {} to {}", from.display(), to.display());
        }
    }
    rename_inside(&glib::user_cache_dir().join(NEW_DIR));
    default_browser(&glib::user_config_dir().join("mimeapps.list"));
    Ok(())
}

/// Files in the profile that had the old name.
fn rename_inside(profile: &Path) {
    let old = profile.join("Splash Unfinished Downloads");
    let new = profile.join("Surf Unfinished Downloads");
    if old.exists() && !new.exists() {
        let _ = std::fs::rename(old, new);
    }
}

/// The user's default browser pointed at the old desktop file.
fn default_browser(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let old = format!("{OLD_ID}.desktop");
    if text.contains(&old) {
        let text = text.replace(&old, &format!("{}.desktop", surf_ui::APP_ID));
        if let Err(e) = glib::file_set_contents(path, text.as_bytes()) {
            eprintln!("surf-browser: cannot update {}: {e}", path.display());
        }
    }
}

/// Says why Surf does not start, in a dialog of its own.
pub fn show_error(message: &str) {
    if adw::init().is_err() {
        return;
    }
    use adw::prelude::*;
    let dialog = adw::AlertDialog::builder().heading("Surf Cannot Start Yet").body(message).build();
    dialog.add_response("close", "Close");
    let main_loop = glib::MainLoop::new(None, false);
    let l = main_loop.clone();
    dialog.connect_closed(move |_| l.quit());
    dialog.present(None::<&gtk::Widget>);
    main_loop.run();
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_browser_follows() {
        let dir = std::env::temp_dir().join(format!("surf-migrate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mimeapps.list");
        std::fs::write(&path, "[Default Applications]\ntext/html=com.splashos.Browser.desktop\n").unwrap();
        super::default_browser(&path);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[Default Applications]\ntext/html=com.splashos.Surf.desktop\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

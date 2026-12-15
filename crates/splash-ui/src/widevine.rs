//! Widevine, the module that plays protected video (streaming services).
//!
//! Chromium downloads it by itself into the profile (`WidevineCdm/`) and
//! names the version to use in a hint file. On Linux it is loaded only at
//! start-up, before the sandbox closes: one that arrives during a session
//! (on a new profile, about a minute after the first start) works only
//! after a restart. Chrome hides this by shipping it; we may not (its
//! licence forbids redistributing it). So: watch the hint file, and when it
//! names a different module than at start-up, ask for a restart.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;

const HINT: &str = "WidevineCdm/latest-component-updated-widevine-cdm";
/// How often the hint file is read until it changes (a small file, once).
const EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
struct State {
    restart: Cell<bool>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

thread_local! {
    static STATE: Rc<State> = Rc::default();
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// At start-up, with the engine's profile folder.
pub fn init(profile: &Path) {
    watch(profile.join(HINT), EVERY);
}

fn watch(path: PathBuf, every: Duration) {
    let at_start = read(&path);
    glib::timeout_add_local(every, move || {
        let now = read(&path);
        if now.is_none() || now == at_start {
            return glib::ControlFlow::Continue;
        }
        log::info!("Widevine installed or updated: protected video plays after a restart");
        let s = STATE.with(Rc::clone);
        s.restart.set(true);
        let listeners: Vec<_> = s.listeners.borrow().clone();
        for f in listeners {
            f();
        }
        glib::ControlFlow::Break
    });
}

/// A new Widevine is waiting for a restart.
pub fn restart_needed() -> bool {
    STATE.with(|s| s.restart.get())
}

/// `f` runs once, when a restart becomes needed.
pub fn connect_changed(f: impl Fn() + 'static) {
    STATE.with(|s| s.listeners.borrow_mut().push(Rc::new(f)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_restart_when_the_hint_changes() {
        let dir = std::env::temp_dir().join(format!("splash-widevine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hint = dir.join(HINT);
        let ctx = glib::MainContext::default();
        let _guard = ctx.acquire().unwrap();
        watch(hint.clone(), Duration::from_millis(10));
        let fired = Rc::new(Cell::new(false));
        connect_changed({
            let fired = fired.clone();
            move || fired.set(true)
        });
        let spin = |ms| {
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                ctx.iteration(false);
            }
        };
        // no module yet: nothing to say
        spin(50);
        assert!(!restart_needed() && !fired.get());
        // Chromium downloads one
        std::fs::create_dir_all(hint.parent().unwrap()).unwrap();
        std::fs::write(&hint, r#"{"Path":"/x/WidevineCdm/4.10.3112.0"}"#).unwrap();
        spin(50);
        assert!(restart_needed() && fired.get());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

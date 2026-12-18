//! Runs CEF's message loop work on the GTK main loop (external message pump).
//!
//! CEF asks for work through OnScheduleMessagePumpWork, from any thread. We
//! hop to the GTK main context and run `do_message_loop_work` there, so the
//! CEF UI thread *is* the GTK main thread and every handler can touch widgets.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use gtk::glib;

/// cefclient never waits longer than this between work calls.
const MAX_DELAY: Duration = Duration::from_millis(1000 / 30);

thread_local! {
    static SCHEDULED: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
    static HEARTBEAT: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
    static IN_WORK: Cell<bool> = const { Cell::new(false) };
}

/// Called by CEF from any thread.
pub fn request(delay_ms: i64) {
    glib::MainContext::default().invoke(move || schedule(delay_ms));
}

fn schedule(delay_ms: i64) {
    SCHEDULED.with_borrow_mut(|slot| {
        if let Some(id) = slot.take() {
            id.remove();
        }
        let source = if delay_ms <= 0 {
            glib::idle_add_local_once(fire)
        } else {
            let delay = Duration::from_millis(delay_ms as u64).min(MAX_DELAY);
            glib::timeout_add_local_once(delay, fire)
        };
        *slot = Some(source);
    });
}

fn fire() {
    SCHEDULED.with_borrow_mut(|slot| slot.take());
    work();
}

fn work() {
    if IN_WORK.replace(true) {
        return;
    }
    cef::do_message_loop_work();
    IN_WORK.set(false);
}

/// Safety net: also do work at least every MAX_DELAY.
pub fn start() {
    let id = glib::timeout_add_local(MAX_DELAY, || {
        work();
        glib::ControlFlow::Continue
    });
    HEARTBEAT.with_borrow_mut(|slot| *slot = Some(id));
}

pub fn stop() {
    HEARTBEAT.with_borrow_mut(|slot| {
        if let Some(id) = slot.take() {
            id.remove();
        }
    });
    SCHEDULED.with_borrow_mut(|slot| {
        if let Some(id) = slot.take() {
            id.remove();
        }
    });
}

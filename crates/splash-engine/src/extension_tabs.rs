//! Pages as tabs to extensions, with SplashOS's CEF
//! (engine/patches/splash/extension-tabs-*): which tab the user has in
//! front (`tabs.query({active: true})`, `tabs.onActivated`), which pages are
//! no tabs (extension popups), and toolbar clicks on extensions without a
//! popup (`action.onClicked`).
//!
//! The functions are SplashOS additions to libcef, looked up at run time: a
//! stock CEF lacks them, and then nothing here does anything.

use std::ffi::{CString, c_char, c_int};
use std::sync::OnceLock;

type ById = unsafe extern "C" fn(c_int) -> c_int;
type Clicked = unsafe extern "C" fn(c_int, *const c_char) -> c_int;

struct Api {
    set_active_tab: Option<ById>,
    hide_from_extensions: Option<ById>,
    action_clicked: Option<Clicked>,
}

fn api() -> &'static Api {
    static API: OnceLock<Api> = OnceLock::new();
    API.get_or_init(|| {
        fn find(name: &str) -> *mut libc::c_void {
            let name = CString::new(name).expect("no NUL");
            // SAFETY: a lookup in the already loaded objects (libcef among
            // them); a missing symbol gives null.
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) }
        }
        let (a, h, c) = (
            find("cef_splash_set_active_tab"),
            find("cef_splash_hide_from_extensions"),
            find("cef_splash_extension_action_clicked"),
        );
        // SAFETY: SplashOS's libcef defines these with exactly these types.
        unsafe {
            Api {
                set_active_tab: (!a.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, ById>(a)),
                hide_from_extensions: (!h.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, ById>(h)),
                action_clicked: (!c.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, Clicked>(c)),
            }
        }
    })
}

pub(crate) fn set_active_tab(browser_id: i32) -> bool {
    // SAFETY: called on the CEF UI thread (GTK's main thread); an unknown id
    // is refused.
    api().set_active_tab.is_some_and(|f| unsafe { f(browser_id) } == 1)
}

pub(crate) fn hide_from_extensions(browser_id: i32) -> bool {
    // SAFETY: as above
    api().hide_from_extensions.is_some_and(|f| unsafe { f(browser_id) } == 1)
}

pub(crate) fn action_clicked(browser_id: i32, extension_id: &str) -> bool {
    let Ok(id) = CString::new(extension_id) else { return false };
    // SAFETY: as above; the string lives for the call
    api().action_clicked.is_some_and(|f| unsafe { f(browser_id, id.as_ptr()) } == 1)
}

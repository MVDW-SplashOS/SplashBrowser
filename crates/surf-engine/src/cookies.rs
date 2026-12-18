//! Cookies brought over from another browser, into the normal windows'
//! cookie store (not private or Tor windows: they keep their own).

use cef::*;

/// A cookie as another browser had it.
#[derive(Clone, Debug)]
pub struct ImportedCookie {
    /// `.example.com` for the site and its subdomains, `example.com` for
    /// that host only.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// -1 unspecified, 0 none, 1 lax, 2 strict.
    pub same_site: i8,
    /// Unix time, microseconds.
    pub expires: i64,
    pub created: i64,
    pub last_access: i64,
}

/// Microseconds from 1601 (CEF's base time) to 1970.
const BASE_OFFSET: i64 = 11_644_473_600 * 1_000_000;

fn base(unix_us: i64) -> Basetime {
    Basetime { val: unix_us + BASE_OFFSET }
}

/// Adds `cookies` to the store (UI thread, CEF running). Returns how many
/// it took; ones it refuses (malformed, or rules newer Chromium enforces)
/// are left out.
pub fn import_cookies(cookies: &[ImportedCookie]) -> usize {
    let Some(manager) = cookie_manager_get_global_manager(None) else {
        log::warn!("import: no cookie store");
        return 0;
    };
    let mut taken = 0;
    for c in cookies {
        let host = c.domain.trim_start_matches('.');
        if host.is_empty() || c.name.is_empty() && c.value.is_empty() {
            continue;
        }
        let scheme = if c.secure { "https" } else { "http" };
        let path = if c.path.starts_with('/') { c.path.as_str() } else { "/" };
        let url = CefString::from(format!("{scheme}://{host}{path}").as_str());
        let cookie = Cookie {
            size: std::mem::size_of::<sys::_cef_cookie_t>(),
            name: CefString::from(c.name.as_str()),
            value: CefString::from(c.value.as_str()),
            // empty: for the URL's host only
            domain: CefString::from(if c.domain.starts_with('.') { c.domain.as_str() } else { "" }),
            path: CefString::from(path),
            secure: c.secure.into(),
            httponly: c.http_only.into(),
            creation: base(c.created),
            last_access: base(c.last_access),
            has_expires: 1,
            expires: base(c.expires),
            same_site: match c.same_site {
                0 => CookieSameSite::NO_RESTRICTION,
                1 => CookieSameSite::LAX_MODE,
                2 => CookieSameSite::STRICT_MODE,
                _ => CookieSameSite::UNSPECIFIED,
            },
            ..Default::default()
        };
        if manager.set_cookie(Some(&url), Some(&cookie), None) == 1 {
            taken += 1;
        }
    }
    manager.flush_store(None);
    taken
}

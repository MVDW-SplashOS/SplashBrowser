//! HTTPS-First (as Firefox's HTTPS-Only mode): an http:// page is asked
//! for over https:// first. When the site has no working secure connection
//! the view reports [`HTTPS_UNAVAILABLE`] (the UI asks whether to continue
//! over http://); the user's yes holds for that site until the browser
//! closes. Local names and addresses are left alone. In Tor windows it is
//! always on (exit relays see http:// traffic), except for .onion sites,
//! which Tor encrypts end to end.
//!
//! Chromium's own HTTPS-Upgrades are off (runtime.rs): they need an
//! interstitial page to fall back, which CEF doesn't have.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The load error of an upgraded page whose https:// version failed;
/// outside Chromium's net error range.
pub const HTTPS_UNAVAILABLE: i32 = -10_000;

static ENABLED: AtomicBool = AtomicBool::new(true);
/// Sites the user chose to open over http://: (session, host); see
/// `WebView::session` (2: Tor).
static ALLOWED: Mutex<Vec<(u8, String)>> = Mutex::new(Vec::new());

/// HTTPS-First on or off (the user's setting).
pub fn set_https_first(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// `url`'s host when it is an http:// address on the default port.
fn http_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    if authority.starts_with('[') {
        return None; // IPv6 literal
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if port.is_some_and(|p| p != "80") {
        return None;
    }
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

/// Names that only mean something nearby: no https:// to expect there.
fn local(host: &str) -> bool {
    !host.contains('.')
        || host.parse::<std::net::Ipv4Addr>().is_ok()
        || ["localhost", "local", "lan", "home", "internal", "home.arpa", "test", "example", "invalid"]
            .iter()
            .any(|t| host == *t || host.ends_with(&format!(".{t}")))
}

/// The https:// address to load instead of `url`, if any.
pub(crate) fn upgrade(url: &str, session: u8) -> Option<String> {
    let tor = session == 2;
    if !tor && !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let host = http_host(url)?;
    let onion = host == "onion" || host.ends_with(".onion");
    if local(&host) || onion || ALLOWED.lock().is_ok_and(|a| a.contains(&(session, host.clone()))) {
        return None;
    }
    let rest = &url["http://".len()..];
    // drop an explicit :80
    let rest = match rest.find(['/', '?', '#']) {
        Some(i) => format!("{}{}", rest[..i].trim_end_matches(":80"), &rest[i..]),
        None => rest.trim_end_matches(":80").to_string(),
    };
    Some(format!("https://{rest}"))
}

/// The user chose to open `url`'s site over http://.
pub(crate) fn allow(url: &str, session: u8) {
    if let (Some(host), Ok(mut a)) = (http_host(url), ALLOWED.lock())
        && !a.contains(&(session, host.clone()))
    {
        a.push((session, host));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades() {
        assert_eq!(upgrade("http://home.mcom.com/archives/", 0).as_deref(), Some("https://home.mcom.com/archives/"));
        assert_eq!(upgrade("http://example.org:80/a?b", 0).as_deref(), Some("https://example.org/a?b"));
        assert_eq!(upgrade("http://example.org", 0).as_deref(), Some("https://example.org"));
        assert_eq!(upgrade("https://example.org/", 0), None);
        assert_eq!(upgrade("http://example.org:8080/", 0), None);
        assert_eq!(upgrade("http://localhost/", 0), None);
        assert_eq!(upgrade("http://127.0.0.1:8767/x", 0), None);
        assert_eq!(upgrade("http://192.168.1.1/", 0), None);
        assert_eq!(upgrade("http://router/", 0), None);
        assert_eq!(upgrade("http://nas.local/", 0), None);
        assert_eq!(upgrade("http://[::1]/", 0), None);
        allow("http://plain.example.net/page", 1);
        assert_eq!(upgrade("http://plain.example.net/other", 1), None);
        assert!(upgrade("http://plain.example.net/other", 0).is_some());
        assert!(upgrade("http://plain.example.net/other", 2).is_some());
        assert_eq!(upgrade("http://duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion/", 2), None);
    }
}

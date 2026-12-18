//! Cookies of another browser, so its sites keep you signed in.
//!
//! Firefox keeps them as they are (cookies.sqlite). Chromium browsers
//! encrypt their values (AES-128-CBC): `v10` with a key from the password
//! "peanuts", `v11` with a key from the password in the desktop's keyring
//! (the Secret Service: GNOME Keyring, KeePassXC…; "Chrome Safe Storage"
//! and the like). Newer Chromium puts the SHA-256 of the cookie's domain in
//! front of the value, which also tells a right key from a wrong one.

use std::collections::HashMap;
use std::path::Path;

use gtk::gio;
use gtk::glib::{self, prelude::*};
use rusqlite::OptionalExtension;

use super::sources::open_copy;

/// Seconds from 1601 (Chromium's times) to 1970.
const CHROMIUM_EPOCH: i64 = 11_644_473_600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    /// `.example.com` for the site and its subdomains, `example.com` for
    /// that host only.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// -1 unspecified, 0 none, 1 lax, 2 strict (Chromium's numbers).
    pub same_site: i8,
    /// Unix time, microseconds.
    pub expires: i64,
    pub created: i64,
    pub last_access: i64,
}

/// What a profile's cookies came to: the ones read, and how many could not
/// be decrypted (no keyring, or a locked one the user did not open).
#[derive(Clone, Debug, Default)]
pub struct Cookies {
    pub cookies: Vec<Cookie>,
    pub locked: usize,
}

impl Cookies {
    /// The sites (registrable-ish: the domain without a leading dot).
    pub fn sites(&self) -> usize {
        let mut sites: Vec<&str> = self.cookies.iter().map(|c| c.domain.trim_start_matches('.')).collect();
        sites.sort_unstable();
        sites.dedup();
        sites.len()
    }
}

// ---- Firefox ---------------------------------------------------------------

pub fn firefox(dir: &Path, work: &Path, now: i64) -> Result<Cookies, String> {
    let file = dir.join("cookies.sqlite");
    if !file.exists() {
        return Ok(Cookies::default());
    }
    let db = open_copy(&file, work)?;
    let q = |e: rusqlite::Error| format!("cookies.sqlite: {e}");
    // containers' cookies (originAttributes) stay behind: Surf has none
    let mut st = db
        .prepare(
            "SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite, creationTime, lastAccessed
             FROM moz_cookies WHERE originAttributes = ''",
        )
        .map_err(q)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, bool>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
            ))
        })
        .map_err(q)?;
    let mut cookies = Vec::new();
    for (domain, name, value, path, expiry, secure, http_only, same_site, created, last_access) in
        rows.filter_map(Result::ok)
    {
        // seconds, or milliseconds in newer versions
        let expires = if expiry > 100_000_000_000 { expiry * 1_000 } else { expiry * 1_000_000 };
        if expires <= now * 1_000_000 || domain.is_empty() {
            continue;
        }
        // Firefox's 0 is both "None" and "not said"; Chromium refuses
        // None without Secure
        let same_site = match same_site {
            1 => 1,
            2 => 2,
            _ if secure => 0,
            _ => -1,
        };
        cookies.push(Cookie { domain, name, value, path, secure, http_only, same_site, expires, created, last_access });
    }
    Ok(Cookies { cookies, locked: 0 })
}

// ---- Chromium --------------------------------------------------------------

pub fn chromium(dir: &Path, work: &Path, now: i64) -> Result<Cookies, String> {
    let file = [dir.join("Network").join("Cookies"), dir.join("Cookies")].into_iter().find(|f| f.exists());
    let Some(file) = file else { return Ok(Cookies::default()) };
    let db = open_copy(&file, work)?;
    let q = |e: rusqlite::Error| format!("Cookies: {e}");
    let version: i64 = db
        .query_row("SELECT value FROM meta WHERE key = 'version'", [], |r| r.get::<_, String>(0))
        .optional()
        .map_err(q)?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    // from version 24 the value starts with the SHA-256 of its domain
    let hashed = version >= 24;
    let mut st = db
        .prepare(
            "SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly,
                    samesite, creation_utc, last_access_utc
             FROM cookies WHERE has_expires = 1 AND expires_utc > ?1",
        )
        .map_err(q)?;
    let since_1601 = (now + CHROMIUM_EPOCH) * 1_000_000;
    let rows = st
        .query_map([since_1601], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, bool>(6)?,
                r.get::<_, bool>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, i64>(10)?,
            ))
        })
        .map_err(q)?;
    let rows: Vec<_> = rows.filter_map(Result::ok).collect();
    let mut keys = Keys::new(rows.iter().any(|r| r.3.starts_with(b"v11")));
    let mut out = Cookies::default();
    let unix = |t: i64| t - CHROMIUM_EPOCH * 1_000_000;
    for (domain, name, value, encrypted, path, expires, secure, http_only, same_site, created, last_access) in rows {
        let value = if !value.is_empty() || encrypted.is_empty() {
            value
        } else {
            match keys.decrypt(&encrypted, hashed.then_some(domain.as_str())) {
                Some(v) => v,
                None => {
                    out.locked += 1;
                    continue;
                }
            }
        };
        out.cookies.push(Cookie {
            domain,
            name,
            value,
            path,
            secure,
            http_only,
            same_site: same_site.clamp(-1, 2) as i8,
            expires: unix(expires),
            created: unix(created),
            last_access: unix(last_access),
        });
    }
    Ok(out)
}

/// The keys to try: `v10`'s, and for `v11` the keyring's passwords (every
/// Chromium browser's: which one is this browser's shows in decrypting).
struct Keys {
    v10: [u8; 16],
    v11: Vec<[u8; 16]>,
}

impl Keys {
    fn new(want_keyring: bool) -> Self {
        let mut v11 = Vec::new();
        if want_keyring {
            match keyring_passwords() {
                Ok(passwords) => v11.extend(passwords.iter().map(|p| key(p))),
                Err(e) => log::info!("import: no keyring for cookies: {e}"),
            }
        }
        // Chromium's own fallback when it had no keyring either
        v11.push(key(b""));
        Keys { v10: key(b"peanuts"), v11 }
    }

    fn decrypt(&mut self, data: &[u8], domain: Option<&str>) -> Option<String> {
        let (prefix, body) = data.split_at_checked(3)?;
        let check = |plain: Vec<u8>| -> Option<String> {
            let plain = match domain {
                Some(d) => {
                    let hash = ring::digest::digest(&ring::digest::SHA256, d.as_bytes());
                    plain.strip_prefix(hash.as_ref())?.to_vec()
                }
                None => plain,
            };
            String::from_utf8(plain).ok()
        };
        match prefix {
            b"v10" => aes_cbc(&self.v10, body).and_then(check),
            b"v11" => {
                let found = self.v11.iter().position(|k| aes_cbc(k, body).and_then(check).is_some())?;
                // the right key first from now on
                self.v11.swap(0, found);
                aes_cbc(&self.v11[0], body).and_then(check)
            }
            _ => None,
        }
    }
}

fn key(password: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA1, std::num::NonZeroU32::MIN, b"saltysalt", password, &mut out);
    out
}

fn aes_cbc(key: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let mut buf = data.to_vec();
    let plain = cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?;
    Some(plain.to_vec())
}

// ---- the keyring -----------------------------------------------------------

const SECRETS: &str = "org.freedesktop.secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";

/// Every Chromium browser's "Safe Storage" password from the Secret
/// Service; a locked keyring is asked to open (the desktop asks for its
/// password). Runs off the main thread.
fn keyring_passwords() -> Result<Vec<Vec<u8>>, String> {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).map_err(|e| e.to_string())?;
            let call = |path: &str, iface: &str, method: &str, args: glib::Variant, reply: &str| {
                bus.call_sync(
                    Some(SECRETS),
                    path,
                    iface,
                    method,
                    Some(&args),
                    Some(glib::VariantTy::new(reply).unwrap()),
                    gio::DBusCallFlags::NONE,
                    5_000,
                    None::<&gio::Cancellable>,
                )
                .map_err(|e| format!("{method}: {e}"))
            };
            // no keyring at all: no waiting for one to start
            let bus_call = |method: &str, args: glib::Variant| {
                bus.call_sync(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    method,
                    Some(&args),
                    None,
                    gio::DBusCallFlags::NONE,
                    2_000,
                    None::<&gio::Cancellable>,
                )
                .map_err(|e| format!("{method}: {e}"))
            };
            let running = bus_call("NameHasOwner", (SECRETS,).to_variant())?.child_value(0).get::<bool>() == Some(true);
            let startable = running
                || bus_call("ListActivatableNames", ().to_variant())?
                    .child_value(0)
                    .get::<Vec<String>>()
                    .is_some_and(|names| names.iter().any(|n| n == SECRETS));
            if !startable {
                return Err("no Secret Service".into());
            }
            let service = "/org/freedesktop/secrets";
            let opened = call(service, SERVICE, "OpenSession", ("plain", "".to_variant()).to_variant(), "(vo)")?;
            let session = opened.child_value(1).get::<glib::variant::ObjectPath>().ok_or("OpenSession: no session")?;
            let mut items: Vec<glib::variant::ObjectPath> = Vec::new();
            let mut locked: Vec<glib::variant::ObjectPath> = Vec::new();
            for schema in ["chrome_libsecret_os_crypt_password_v2", "chrome_libsecret_os_crypt_password_v1"] {
                let attrs = HashMap::from([("xdg:schema".to_string(), schema.to_string())]);
                let found = call(service, SERVICE, "SearchItems", (attrs,).to_variant(), "(aoao)")?;
                items.extend(found.child_value(0).get::<Vec<glib::variant::ObjectPath>>().unwrap_or_default());
                locked.extend(found.child_value(1).get::<Vec<glib::variant::ObjectPath>>().unwrap_or_default());
            }
            if !locked.is_empty() {
                let reply = call(service, SERVICE, "Unlock", (locked.clone(),).to_variant(), "(aoo)")?;
                items.extend(reply.child_value(0).get::<Vec<glib::variant::ObjectPath>>().unwrap_or_default());
                let prompt = reply.child_value(1).str().unwrap_or("/").to_string();
                if prompt != "/" && prompt_user(&bus, &context, &prompt) {
                    items.extend(locked);
                }
            }
            items.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            items.dedup_by(|a, b| a.as_str() == b.as_str());
            if items.is_empty() {
                return Ok(Vec::new());
            }
            let secrets =
                call(service, SERVICE, "GetSecrets", (items, session).to_variant(), "(a{o(oayays)})")?.child_value(0);
            let mut out = Vec::new();
            for entry in secrets.iter() {
                // {path: (session, parameters, value, content type)}
                if let Some(value) = entry.child_value(1).child_value(2).get::<Vec<u8>>() {
                    out.push(value);
                }
            }
            Ok(out)
        })
        .map_err(|e| e.to_string())?
}

/// Shows the keyring's unlock prompt and waits (at most 2 minutes) for
/// its answer. Whether it was opened.
fn prompt_user(bus: &gio::DBusConnection, context: &glib::MainContext, prompt: &str) -> bool {
    let answer = std::rc::Rc::new(std::cell::Cell::new(None::<bool>));
    let a = answer.clone();
    let id = bus.signal_subscribe(
        Some(SECRETS),
        Some("org.freedesktop.Secret.Prompt"),
        Some("Completed"),
        Some(prompt),
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, params| {
            // (dismissed, result)
            a.set(Some(!params.child_value(0).get::<bool>().unwrap_or(true)));
        },
    );
    let shown = bus
        .call_sync(
            Some(SECRETS),
            prompt,
            "org.freedesktop.Secret.Prompt",
            "Prompt",
            Some(&("",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            10_000,
            None::<&gio::Cancellable>,
        )
        .is_ok();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while shown && answer.get().is_none() && std::time::Instant::now() < end {
        if !context.iteration(false) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    #[allow(deprecated)]
    bus.signal_unsubscribe(id);
    answer.get() == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};

    fn encrypt(password: &[u8], plain: &[u8]) -> Vec<u8> {
        let k = key(password);
        let mut buf = plain.to_vec();
        buf.resize(plain.len() + 16, 0);
        let n = cbc::Encryptor::<aes::Aes128>::new(&k.into(), &[b' '; 16].into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len())
            .unwrap()
            .len();
        buf.truncate(n);
        buf
    }

    /// Run in a session with a Secret Service holding a Chromium password
    /// "test-secret" (see the README's import notes).
    #[test]
    #[ignore]
    fn reads_the_keyring() {
        let passwords = keyring_passwords().unwrap();
        assert!(passwords.iter().any(|p| p == b"test-secret"), "{passwords:?}");
    }

    #[test]
    fn decrypts_chromium_values() {
        let mut keys = Keys { v10: key(b"peanuts"), v11: vec![key(b"wrong"), key(b"right")] };
        let mut v10 = b"v10".to_vec();
        v10.extend(encrypt(b"peanuts", b"session=1"));
        assert_eq!(keys.decrypt(&v10, None).as_deref(), Some("session=1"));
        // the domain's hash in front tells the right key
        let hash = ring::digest::digest(&ring::digest::SHA256, b".example.com");
        let mut plain = hash.as_ref().to_vec();
        plain.extend(b"token");
        let mut v11 = b"v11".to_vec();
        v11.extend(encrypt(b"right", &plain));
        assert_eq!(keys.decrypt(&v11, Some(".example.com")).as_deref(), Some("token"));
        assert_eq!(keys.decrypt(&v11, Some(".other.com")), None);
        let mut unknown = b"v11".to_vec();
        unknown.extend(encrypt(b"nobody's", b"x"));
        assert_eq!(keys.decrypt(&unknown, None), None);
    }
}

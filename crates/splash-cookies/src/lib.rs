//! Cookie banner blocking for SplashBrowser: I Still Don't Care About
//! Cookies (ISDCAC, GPL-3.0, OhMyGuus; a fork of Daniel Kladnik's I don't
//! care about cookies) without the extension.
//!
//! ISDCAC's background script is Rust here ([`Rules`]): which consent
//! scripts are never loaded (by address, for the page's site), and what a
//! page gets: ISDCAC's common CSS that hides banners, the site's own CSS,
//! and a script that clicks the banner away (the site's handler, or the
//! default one that looks for "accept"/"close" buttons). The CSS and the
//! click scripts are ISDCAC's, as imported into `isdcac/`
//! (tools/import_isdcac.py).

use std::collections::HashMap;

use serde_json::Value;

/// The rules as imported.
pub const RULES_JSON: &str = include_str!("../isdcac/rules.json");
const COMMON_CSS: &str = include_str!("../isdcac/common.css");

fn handler_code(name: &str) -> Option<&'static str> {
    Some(match name {
        "0_defaultClickHandler" => include_str!("../isdcac/js/0_defaultClickHandler.js"),
        "2_sessionStorageHandler" => include_str!("../isdcac/js/2_sessionStorageHandler.js"),
        "3_localStorageHandler" => include_str!("../isdcac/js/3_localStorageHandler.js"),
        "5_clickHandler" => include_str!("../isdcac/js/5_clickHandler.js"),
        "6_cookieHandler" => include_str!("../isdcac/js/6_cookieHandler.js"),
        "8_googleHandler" => include_str!("../isdcac/js/8_googleHandler.js"),
        "embedsHandler" => include_str!("../isdcac/js/embedsHandler.js"),
        _ => return None,
    })
}

struct Block {
    /// Part of the address.
    r: String,
    /// With the query string (else without it).
    q: bool,
    /// Sites where it is not blocked.
    e: Vec<String>,
}

#[derive(Default)]
struct Site {
    css: Option<String>,
    common: Option<String>,
    handler: Option<String>,
}

pub struct Rules {
    version: String,
    sites: HashMap<String, Site>,
    commons: HashMap<String, String>,
    handlers: HashMap<String, String>,
    common: Vec<Block>,
    groups: Vec<(String, Vec<Block>)>,
    specific: HashMap<String, Vec<String>>,
}

/// What a page (or a frame of it) gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// Stylesheet that hides banners.
    pub css: String,
    /// Scripts to run once the document is there, each on its own.
    pub scripts: Vec<&'static str>,
}

/// A key that is a number or a string, as text.
fn key(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn blocks(v: &Value) -> Vec<Block> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            Some(Block {
                r: b["r"].as_str()?.to_string(),
                q: b["q"].as_bool().unwrap_or(false),
                e: b["e"].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(str::to_string)).collect(),
            })
        })
        .collect()
}

/// The host of an http(s) address without "www.", "ww2." and the like
/// (ISDCAC's `getHostname(url, true)`), lower case.
pub fn site_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = authority.split(':').next()?.trim_end_matches('.').to_ascii_lowercase();
    // ^w{2,3}\d*\.
    let ws = host.bytes().take_while(|&b| b == b'w').count();
    if (2..=3).contains(&ws) {
        let digits = host[ws..].bytes().take_while(u8::is_ascii_digit).count();
        if host.as_bytes().get(ws + digits) == Some(&b'.') {
            return Some(host[ws + digits + 1..].to_string());
        }
    }
    Some(host)
}

/// The host and the domains above it, down to two labels (`host_levels`).
fn levels(host: &str) -> Vec<&str> {
    let mut out = vec![host];
    let mut h = host;
    while let Some((_, rest)) = h.split_once('.') {
        if !rest.contains('.') {
            break;
        }
        out.push(rest);
        h = rest;
    }
    out
}

impl Default for Rules {
    fn default() -> Self {
        Self::new()
    }
}

impl Rules {
    pub fn new() -> Rules {
        let v: Value = serde_json::from_str(RULES_JSON).expect("isdcac/rules.json is valid");
        let map = |v: &Value| -> HashMap<String, String> {
            v.as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        };
        let sites = v["rules"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(host, r)| {
                let site =
                    Site { css: r["s"].as_str().map(str::to_string), common: key(&r["c"]), handler: key(&r["j"]) };
                (host.clone(), site)
            })
            .collect();
        let b = &v["block_urls"];
        Rules {
            version: v["version"].as_str().unwrap_or("0").to_string(),
            sites,
            commons: map(&v["commons"]),
            handlers: map(&v["handlers"]),
            common: blocks(&b["common"]),
            groups: b["common_groups"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), blocks(v))).collect(),
            specific: b["specific"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| {
                    let list = v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string));
                    (k.clone(), list.collect())
                })
                .collect(),
        }
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn len(&self) -> usize {
        self.sites.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    /// Whether a script, stylesheet or XHR at `url`, on a page at `page_url`,
    /// is a consent tool to leave out (ISDCAC's `blockUrlCallback`).
    pub fn blocks(&self, url: &str, page_url: &str) -> bool {
        let Some(page) = site_host(page_url) else { return false };
        let levels = levels(&page);
        let clean = url.split('?').next().unwrap_or(url);
        // a matching rule decides, an exception for this site too
        let check = |list: &[Block]| -> Option<bool> {
            let b = list.iter().find(|b| if b.q { url.contains(&b.r) } else { clean.contains(&b.r) })?;
            Some(!b.e.iter().any(|e| levels.contains(&e.as_str())))
        };
        for (word, list) in &self.groups {
            if url.contains(word.as_str())
                && let Some(decision) = check(list)
            {
                return decision;
            }
        }
        if let Some(decision) = check(&self.common) {
            return decision;
        }
        levels.iter().filter_map(|l| self.specific.get(*l)).any(|rules| rules.iter().any(|r| url.contains(r.as_str())))
    }

    /// What a page of the site at `page_url` gets (ISDCAC's `doTheMagic`).
    pub fn page(&self, page_url: &str) -> Option<Page> {
        let host = site_host(page_url)?;
        let mut css = String::from(COMMON_CSS);
        let mut scripts = vec![handler_code("embedsHandler")?];
        let site = levels(&host)
            .into_iter()
            .filter_map(|l| self.sites.get(l))
            .find(|s| s.css.is_some() || s.common.is_some() || s.handler.is_some());
        match site {
            Some(site) => {
                for extra in
                    [site.css.as_deref(), site.common.as_ref().and_then(|c| self.commons.get(c)).map(String::as_str)]
                        .into_iter()
                        .flatten()
                {
                    css.push('\n');
                    css.push_str(extra);
                }
                if let Some(code) =
                    site.handler.as_ref().and_then(|j| self.handlers.get(j)).and_then(|n| handler_code(n))
                {
                    scripts.push(code);
                }
            }
            None => scripts.push(handler_code("0_defaultClickHandler")?),
        }
        Some(Page { css, scripts })
    }
}

/// The page's part, to evaluate when the frame's script context is
/// created: the stylesheet goes in as soon as there is a document, the
/// scripts run once it is parsed, each in a function of its own (nothing on
/// the page's window). The scripts are function literals, not `eval`: pages
/// whose Content-Security-Policy forbids eval still get them.
pub fn page_script(page: &Page) -> String {
    let css = serde_json::to_string(&page.css).unwrap_or_default();
    let mut scripts = String::new();
    for code in &page.scripts {
        scripts.push_str("function (chrome) {\n");
        scripts.push_str(code);
        scripts.push_str("\n},\n");
    }
    format!(
        r#"(function () {{
  const css = {css};
  const scripts = [{scripts}];
  const style = () => {{
    const root = document.documentElement;
    if (!root) return false;
    const s = document.createElement('style');
    s.id = 'splash-cookie-banners';
    s.textContent = css;
    (document.head || root).appendChild(s);
    return true;
  }};
  if (!style()) {{
    const o = new MutationObserver(() => {{ if (style()) o.disconnect(); }});
    o.observe(document, {{ childList: true, subtree: true }});
  }}
  const run = () => {{
    // what ISDCAC's scripts ask the extension (only for its badge)
    const chrome = {{ runtime: {{ sendMessage() {{}} }} }};
    for (const f of scripts) {{
      try {{ f(chrome); }} catch (e) {{ console.warn('cookie banners:', e); }}
    }}
  }};
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', run, {{ once: true }});
  else run();
}})();"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(site_host("https://www.example.co.uk/a").as_deref(), Some("example.co.uk"));
        assert_eq!(site_host("https://ww2.example.com/").as_deref(), Some("example.com"));
        assert_eq!(site_host("https://w.example.com/").as_deref(), Some("w.example.com"));
        assert_eq!(levels("a.b.example.com"), ["a.b.example.com", "b.example.com", "example.com"]);
    }

    #[test]
    fn pages() {
        let rules = Rules::new();
        assert!(rules.len() > 10_000);
        let yt = rules.page("https://www.youtube.com/watch?v=x").unwrap();
        assert!(yt.css.contains("ytd-consent-bump-v2-lightbox"));
        assert_eq!(yt.scripts.len(), 2);
        // an unknown site: the common CSS and the default click handler
        let other = rules.page("https://unknown.example/").unwrap();
        assert!(other.scripts[1].contains("searchLoop"));
        assert!(rules.page("file:///x").is_none());
    }

    #[test]
    fn blocking() {
        let rules = Rules::new();
        assert!(rules.blocks("https://cdn.iubenda.com/iubenda_cs.js", "https://shop.example/"));
        assert!(rules.blocks("http://cdn.iubenda.com/iubenda_cs.js", "http://www.cookietest.org/"));
        // with an exception for that site
        assert!(!rules.blocks("https://cdn.iubenda.com/iubenda_cs.js", "https://www.mediaset.it/"));
        assert!(rules.blocks("https://www.bt.com/consumer/cookie/client.js", "https://www.bt.com/"));
        assert!(!rules.blocks("https://www.bt.com/consumer/cookie/client.js", "https://shop.example/"));
        assert!(!rules.blocks("https://example.org/app.js", "https://example.org/"));
    }
}

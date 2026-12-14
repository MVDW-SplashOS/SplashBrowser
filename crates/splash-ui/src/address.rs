//! Turning what the user typed in the address bar into a URI.

/// `None` for empty input. URLs pass through, things that look like a host
/// get `https://` (or `http://` for localhost), anything else is a search:
/// `search` with `%s` where the words go (see prefs::Prefs::search_template).
pub fn to_uri(input: &str, search: &str) -> Option<String> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    let has_scheme = text.contains("://")
        || ["about:", "data:", "file:", "view-source:", "javascript:", "mailto:"].iter().any(|s| text.starts_with(s));
    if has_scheme {
        return Some(text.to_string());
    }
    if !text.contains(char::is_whitespace) {
        let host = text.split(['/', '?', '#']).next().unwrap_or("");
        let name =
            host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h);
        if name == "localhost" || name.parse::<std::net::Ipv4Addr>().is_ok() || name.starts_with('[') {
            return Some(format!("http://{text}"));
        }
        if looks_like_domain(name) {
            return Some(format!("https://{text}"));
        }
    }
    let words = encode_query(text);
    Some(if search.contains("%s") { search.replacen("%s", &words, 1) } else { format!("{search}{words}") })
}

/// A search for `words` (never taken as an address).
pub fn search(words: &str, search: &str) -> String {
    let words = encode_query(words.trim());
    if search.contains("%s") { search.replacen("%s", &words, 1) } else { format!("{search}{words}") }
}

fn looks_like_domain(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-'))
        && labels.iter().all(|l| l.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && labels.last().is_some_and(|tld| tld.len() >= 2 && tld.chars().all(char::is_alphabetic))
}

fn encode_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "https://duckduckgo.com/?q=%s";

    #[test]
    fn urls_pass_through() {
        assert_eq!(to_uri(" https://example.com/a?b ", S), Some("https://example.com/a?b".into()));
        assert_eq!(to_uri("about:blank", S), Some("about:blank".into()));
        assert_eq!(to_uri("file:///etc/os-release", S), Some("file:///etc/os-release".into()));
    }

    #[test]
    fn hosts_get_a_scheme() {
        assert_eq!(to_uri("example.com", S), Some("https://example.com".into()));
        assert_eq!(to_uri("sub.example.co.uk/path?q=1", S), Some("https://sub.example.co.uk/path?q=1".into()));
        assert_eq!(to_uri("localhost:8080/x", S), Some("http://localhost:8080/x".into()));
        assert_eq!(to_uri("192.168.1.1", S), Some("http://192.168.1.1".into()));
    }

    #[test]
    fn everything_else_is_a_search() {
        assert_eq!(to_uri("rust gtk", S), Some("https://duckduckgo.com/?q=rust+gtk".into()));
        assert_eq!(to_uri("splashos", S), Some("https://duckduckgo.com/?q=splashos".into()));
        assert_eq!(to_uri("what is 1+1?", S), Some("https://duckduckgo.com/?q=what+is+1%2B1%3F".into()));
        assert_eq!(to_uri("version 1.2", S), Some("https://duckduckgo.com/?q=version+1.2".into()));
        assert_eq!(to_uri("   ", S), None);
        assert_eq!(
            to_uri("a b", "https://s.example/find?q=%s&lang=en"),
            Some("https://s.example/find?q=a+b&lang=en".into())
        );
        assert_eq!(to_uri("a b", "https://s.example/?q="), Some("https://s.example/?q=a+b".into()));
    }
}

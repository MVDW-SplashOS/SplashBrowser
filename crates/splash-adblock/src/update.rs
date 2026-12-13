//! Keeps the filter lists fresh.
//!
//! The package ships a copy of [`LISTS`] (and `resources.json`) under
//! /usr/share/splash-browser/adblock; that copy ages with the package. The
//! browser calls [`run`] in the background when [`due`] says so, which writes
//! new copies to the user's directory, where they win over the package's
//! from the next start on. A download that fails or does not look like a
//! filter list leaves the copy in use alone.

use std::path::Path;
use std::time::{Duration, SystemTime};

/// File name (`ubo-*`: trusted, see [`crate::TRUSTED`]) and address.
/// uBO's `.min.txt` builds have their `!#include`s resolved already.
pub const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt"),
    ("ubo-filters.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/filters.min.txt"),
    ("ubo-privacy.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/privacy.min.txt"),
    ("ubo-unbreak.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/unbreak.min.txt"),
    ("ubo-quick-fixes.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/quick-fixes.min.txt"),
    ("ubo-badware.txt", "https://ublockorigin.github.io/uAssetsCDN/filters/badware.min.txt"),
];

/// How old the user's lists may get. uBO updates its own lists about
/// every 4 days too.
pub const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);

/// Touched in `<dir>` after an update that got every list.
const STAMP: &str = "updated";

/// Whether the lists in `dir` (the user's directory) need an update:
/// never updated, or longer than [`MAX_AGE`] ago.
pub fn due(dir: &Path, now: SystemTime) -> bool {
    let Ok(when) = std::fs::metadata(dir.join(STAMP)).and_then(|m| m.modified()) else { return true };
    // a stamp in the future (a clock that was wrong) counts as old
    now.duration_since(when).map_or(true, |age| age > MAX_AGE)
}

/// Whether a download is a filter list rather than, say, an error page.
pub fn looks_like_list(text: &str) -> bool {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    (text.starts_with("[Adblock") || text.starts_with('!'))
        && text.lines().filter(|l| !l.starts_with('!')).count() >= 10
}

/// What [`run`] did.
#[derive(Debug, Default)]
pub struct Report {
    pub updated: Vec<&'static str>,
    /// list file name and why it was not updated
    pub failed: Vec<(&'static str, String)>,
}

/// Fetches every list in [`LISTS`] with `fetch` (address → body) into
/// `<dir>/lists/`. Each list is replaced whole (written next to the old one,
/// then renamed over it), so a reader never sees half a list.
pub fn run(dir: &Path, fetch: impl Fn(&str) -> Result<String, String>) -> Report {
    let mut report = Report::default();
    let lists = dir.join("lists");
    if let Err(e) = std::fs::create_dir_all(&lists) {
        report.failed = LISTS.iter().map(|&(name, _)| (name, format!("{}: {e}", lists.display()))).collect();
        return report;
    }
    for &(name, url) in LISTS {
        let result = fetch(url).and_then(|text| {
            if !looks_like_list(&text) {
                return Err(format!("{url} did not send a filter list"));
            }
            let tmp = lists.join(format!(".{name}.part"));
            std::fs::write(&tmp, text)
                .and_then(|()| std::fs::rename(&tmp, lists.join(name)))
                .map_err(|e| format!("{}: {e}", lists.display()))
        });
        match result {
            Ok(()) => report.updated.push(name),
            Err(e) => report.failed.push((name, e)),
        }
    }
    if report.failed.is_empty() {
        // a failed list is tried again at the next start
        if let Err(e) = std::fs::write(dir.join(STAMP), b"") {
            log::warn!("adblock: cannot write {}: {e}", dir.join(STAMP).display());
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("splash-adblock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn list(title: &str) -> String {
        let mut text = format!("[Adblock Plus 2.0]\n! Title: {title}\n");
        for i in 0..20 {
            text.push_str(&format!("||ads{i}.example^\n"));
        }
        text
    }

    #[test]
    fn tells_lists_from_other_pages() {
        assert!(looks_like_list(&list("EasyList")));
        assert!(looks_like_list(&format!("\u{feff}! Title: uBO\n{}", "##.ad\n".repeat(10))));
        assert!(!looks_like_list("<!DOCTYPE html><html>404</html>"));
        assert!(!looks_like_list("[Adblock Plus 2.0]\n! Title: empty\n"));
        assert!(!looks_like_list(""));
    }

    #[test]
    fn updates_and_stamps() {
        let dir = temp("update");
        let now = SystemTime::now();
        assert!(due(&dir, now));
        let report = run(&dir, |url| Ok(list(url)));
        assert_eq!(report.updated.len(), LISTS.len());
        assert!(report.failed.is_empty());
        assert!(!due(&dir, now));
        assert!(due(&dir, now + MAX_AGE + Duration::from_secs(60)));
        let text = std::fs::read_to_string(dir.join("lists/easylist.txt")).unwrap();
        assert!(text.contains("easylist.to"));
        // no leftovers next to the lists
        let names: Vec<_> = std::fs::read_dir(dir.join("lists")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), LISTS.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_the_old_list_when_a_download_fails() {
        let dir = temp("fail");
        run(&dir, |url| Ok(list(url)));
        std::fs::remove_file(dir.join(STAMP)).unwrap();
        let report = run(&dir, |url| {
            if url.contains("easyprivacy") {
                Ok("<html>Service Unavailable</html>".into())
            } else if url.contains("badware") {
                Err("timed out".into())
            } else {
                Ok(list("new"))
            }
        });
        assert_eq!(report.failed.len(), 2);
        assert_eq!(report.updated.len(), LISTS.len() - 2);
        // the old copies stay, and the next start tries again
        assert!(std::fs::read_to_string(dir.join("lists/easyprivacy.txt")).unwrap().contains("easyprivacy"));
        assert!(std::fs::read_to_string(dir.join("lists/ubo-badware.txt")).unwrap().contains("badware"));
        assert!(due(&dir, SystemTime::now()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn user_lists_win_over_the_package_copy() {
        let dir = temp("stack");
        let (user, system) = (dir.join("user"), dir.join("system"));
        for d in [&user, &system] {
            std::fs::create_dir_all(d.join("lists")).unwrap();
        }
        std::fs::write(system.join("lists/easylist.txt"), "||old-ads.example^\n").unwrap();
        std::fs::write(system.join("lists/extra.txt"), "||extra.example^\n").unwrap();
        std::fs::write(user.join("lists/easylist.txt"), "||new-ads.example^\n").unwrap();
        let blocker = crate::Blocker::load_dirs(&[&user, &system]).unwrap().unwrap();
        let check = |url| blocker.check(url, "https://site.example/", "script", "GET");
        assert_eq!(check("https://new-ads.example/a.js"), crate::Decision::Block);
        assert_eq!(check("https://extra.example/a.js"), crate::Decision::Block);
        assert_eq!(check("https://old-ads.example/a.js"), crate::Decision::Allow);
        // nothing anywhere: blocking off, not an error
        assert!(crate::Blocker::load_dirs(&[&dir.join("none")]).unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

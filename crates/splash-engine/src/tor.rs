//! Tor windows (as Brave's Private Windows with Tor): pages of the Tor
//! session go through a tor process the browser starts itself, over SOCKS5
//! with remote DNS. SplashOS's CEF build sends each request's top-frame site
//! as SOCKS credentials to that one port (patches/splash/tor-socks-chromium),
//! so Tor gives every site its own circuit. WebRTC may only use the proxy.
//!
//! tor runs from the first Tor page until the Tor session ends
//! ([`crate::end_tor_session`]) or the browser exits (tor watches our pid).
//! `SPLASH_TOR` names the tor binary; else `tor` is looked up in PATH.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::OnceLock;

use gtk::glib;

/// Where the Tor connection is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TorStatus {
    /// No tor process (no Tor page yet, or the Tor session ended).
    Stopped,
    /// tor is building its first circuit: percent done, what it does.
    Connecting { percent: u8, summary: String },
    /// Pages can load.
    Connected,
    /// tor could not start or stopped: why.
    Failed(String),
}

/// The loopback port tor's SOCKS listener uses, chosen at startup: the CEF
/// patch only sends site credentials to this port.
static SOCKS_PORT: OnceLock<u16> = OnceLock::new();

type Observer = Rc<dyn Fn(&TorStatus)>;

thread_local! {
    static STATUS: RefCell<TorStatus> = const { RefCell::new(TorStatus::Stopped) };
    static OBSERVERS: RefCell<Vec<(u64, Observer)>> = const { RefCell::new(Vec::new()) };
    static NEXT_OBSERVER: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    static ON_CONNECTED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
    static CHILD: RefCell<Option<Child>> = const { RefCell::new(None) };
    /// Bumped for every tor started: lines of an older one are ignored.
    static GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Picks the SOCKS port (once, before CEF starts) and returns the
/// `enable-features` entry for the CEF patch.
pub(crate) fn feature_switch() -> Option<String> {
    let port = *SOCKS_PORT.get_or_init(|| {
        // a free port now; tor binds it when a Tor window opens
        std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_or(0, |a| a.port())
    });
    (port != 0).then(|| format!("SplashSocksSiteCredentials:port/{port}"))
}

/// The proxy the Tor session uses.
pub(crate) fn proxy_server() -> Option<String> {
    SOCKS_PORT.get().filter(|p| **p != 0).map(|p| format!("socks5://127.0.0.1:{p}"))
}

pub fn tor_status() -> TorStatus {
    STATUS.with_borrow(Clone::clone)
}

/// Calls `f` (on the UI thread) whenever the status changes; returns an id
/// for [`disconnect_tor_status`].
pub fn connect_tor_status(f: impl Fn(&TorStatus) + 'static) -> u64 {
    let id = NEXT_OBSERVER.get();
    NEXT_OBSERVER.set(id + 1);
    OBSERVERS.with_borrow_mut(|o| o.push((id, Rc::new(f))));
    id
}

pub fn disconnect_tor_status(id: u64) {
    OBSERVERS.with_borrow_mut(|o| o.retain(|(i, _)| *i != id));
}

fn set_status(status: TorStatus) {
    if STATUS.with_borrow(|s| *s == status) {
        return;
    }
    match &status {
        TorStatus::Connecting { percent, summary } => log::debug!("tor: {percent}% {summary}"),
        other => log::info!("tor: {other:?}"),
    }
    STATUS.replace(status.clone());
    let observers: Vec<Observer> = OBSERVERS.with_borrow(|o| o.iter().map(|(_, f)| f.clone()).collect());
    for f in observers {
        f(&status);
    }
    if status == TorStatus::Connected {
        for f in ON_CONNECTED.with_borrow_mut(std::mem::take) {
            f();
        }
    }
}

/// Runs `f` once Tor is connected (now if it is), starting tor if needed.
pub(crate) fn when_connected(f: impl FnOnce() + 'static) {
    if tor_status() == TorStatus::Connected {
        f();
        return;
    }
    ON_CONNECTED.with_borrow_mut(|v| v.push(Box::new(f)));
    start();
}

fn tor_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SPLASH_TOR") {
        return Some(path.into());
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    std::env::split_paths(&path).chain([PathBuf::from("/usr/sbin")]).map(|d| d.join("tor")).find(|p| p.is_file())
}

/// tor's state (consensus, guards): kept, so later sessions connect faster.
fn data_dir() -> PathBuf {
    glib::user_cache_dir().join("splash-browser").join("tor")
}

/// Control files of the running tor (its port, cookie): runtime only.
fn control_dir() -> PathBuf {
    glib::user_runtime_dir().join("splash-browser-tor")
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // tor refuses a data directory others can read
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Starts tor unless it runs (or is starting).
pub fn start() {
    if matches!(tor_status(), TorStatus::Connecting { .. } | TorStatus::Connected) {
        return;
    }
    let Some(socks) = proxy_server() else {
        return set_status(TorStatus::Failed("No free port for Tor".into()));
    };
    let Some(tor) = tor_binary() else {
        return set_status(TorStatus::Failed("Tor is not installed".into()));
    };
    let (data, control) = (data_dir(), control_dir());
    if let Err(e) = private_dir(&data).and_then(|_| private_dir(&control)) {
        return set_status(TorStatus::Failed(format!("Cannot create Tor's folder: {e}")));
    }
    let _ = std::fs::remove_file(control.join("controlport"));
    let port = socks.trim_start_matches("socks5://");
    let mut command = Command::new(&tor);
    command
        .args(["--ignore-missing-torrc", "-f", "/dev/null", "--defaults-torrc", "/dev/null"])
        .arg("--DataDirectory")
        .arg(&data)
        // the default IsolateSOCKSAuth gives each site (its credentials) its own circuit
        .args(["--SocksPort", &format!("{port} IsolateSOCKSAuth")])
        .args(["--ControlPort", "auto", "--CookieAuthentication", "1"])
        .arg("--ControlPortWriteToFile")
        .arg(control.join("controlport"))
        .arg("--CookieAuthFile")
        .arg(control.join("control_auth_cookie"))
        .args(["--__OwningControllerProcess", &std::process::id().to_string()])
        .args(["--ClientOnly", "1", "--AvoidDiskWrites", "1", "--Log", "notice stdout"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // tor ends with us even if we crash
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return set_status(TorStatus::Failed(format!("Tor did not start: {e}"))),
    };
    log::info!("tor started ({}, pid {}, SOCKS {port})", tor.display(), child.id());
    let generation = GENERATION.get() + 1;
    GENERATION.set(generation);
    let stdout = child.stdout.take();
    CHILD.replace(Some(child));
    set_status(TorStatus::Connecting { percent: 0, summary: "Starting".into() });
    if let Some(stdout) = stdout {
        std::thread::spawn(move || read_log(stdout, generation));
    }
}

/// Follows tor's log (its stdout) on a thread: bootstrap progress, errors.
fn read_log(stdout: impl Read, generation: u64) {
    let mut last_problem = None::<String>;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let update = if let Some((percent, summary)) = bootstrap_line(&line) {
            Some(if percent >= 100 { TorStatus::Connected } else { TorStatus::Connecting { percent, summary } })
        } else {
            if line.contains("[err]") || line.contains("[warn]") {
                log::warn!("tor: {line}");
                last_problem = line.split("] ").nth(1).map(str::to_owned);
            }
            None
        };
        if let Some(status) = update {
            glib::MainContext::default().invoke(move || {
                if GENERATION.get() == generation {
                    set_status(status);
                }
            });
        }
    }
    // stdout closed: tor exited
    glib::MainContext::default().invoke(move || {
        if GENERATION.get() != generation {
            return;
        }
        if let Some(mut child) = CHILD.take() {
            let _ = child.wait();
        }
        let why = last_problem.unwrap_or_else(|| "Tor stopped".into());
        set_status(TorStatus::Failed(why));
    });
}

/// `(percent, summary)` of a "Bootstrapped 45% (tag): Summary" log line.
fn bootstrap_line(line: &str) -> Option<(u8, String)> {
    let rest = &line[line.find("Bootstrapped ")? + "Bootstrapped ".len()..];
    let (percent, rest) = rest.split_once('%')?;
    let summary = rest.split_once("): ").map_or("", |(_, s)| s);
    Some((percent.trim().parse().ok()?, summary.trim().to_owned()))
}

/// Stops tor (the Tor session ended).
pub(crate) fn stop() {
    GENERATION.set(GENERATION.get() + 1);
    ON_CONNECTED.with_borrow_mut(Vec::clear);
    if let Some(mut child) = CHILD.take() {
        let _ = child.kill();
        let _ = child.wait();
        log::info!("tor stopped");
    }
    set_status(TorStatus::Stopped);
}

/// New circuits for new connections (tor's NEWNYM); `done` gets whether
/// tor took it. The session's open connections are closed by the caller.
pub(crate) fn new_identity(done: impl FnOnce(bool) + 'static) {
    let control = control_dir();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = signal_newnym(&control);
        if let Err(e) = &result {
            log::warn!("tor: new circuits failed: {e}");
        }
        let _ = tx.send(result.is_ok());
    });
    let done = RefCell::new(Some(done));
    glib::timeout_add_local(std::time::Duration::from_millis(50), move || match rx.try_recv() {
        Ok(ok) => {
            if let Some(f) = done.take() {
                f(ok);
            }
            glib::ControlFlow::Break
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(_) => {
            if let Some(f) = done.take() {
                f(false);
            }
            glib::ControlFlow::Break
        }
    });
}

fn signal_newnym(control: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let port_file = std::fs::read_to_string(control.join("controlport"))?;
    let addr = port_file.trim().strip_prefix("PORT=").ok_or_else(|| Error::new(ErrorKind::InvalidData, "port file"))?;
    let cookie = std::fs::read(control.join("control_auth_cookie"))?;
    let hex: String = cookie.iter().map(|b| format!("{b:02x}")).collect();
    let mut stream = std::net::TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    for command in [format!("AUTHENTICATE {hex}"), "SIGNAL NEWNYM".to_owned()] {
        stream.write_all(format!("{command}\r\n").as_bytes())?;
        let mut reply = String::new();
        reader.read_line(&mut reply)?;
        if !reply.starts_with("250") {
            let verb = command.split(' ').next().unwrap_or_default();
            return Err(Error::other(format!("{verb}: {}", reply.trim())));
        }
    }
    let _ = stream.write_all(b"QUIT\r\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::bootstrap_line;

    #[test]
    fn bootstrap_lines() {
        assert_eq!(
            bootstrap_line(
                "Dec 16 13:50:01.000 [notice] Bootstrapped 45% (requesting_descriptors): Asking for relay descriptors"
            ),
            Some((45, "Asking for relay descriptors".into()))
        );
        assert_eq!(
            bootstrap_line("Dec 16 13:50:09.000 [notice] Bootstrapped 100% (done): Done"),
            Some((100, "Done".into()))
        );
        assert_eq!(bootstrap_line("Dec 16 13:50:09.000 [notice] Opening Socks listener"), None);
    }
}

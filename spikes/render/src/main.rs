//! Rendering spike for SplashBrowser.
//!
//! Shows a CEF browser, rendered off-screen, inside a GTK4/libadwaita window.
//! Two frame paths:
//!   * dmabuf: OnAcceleratedPaint -> EGL import -> GPU blit into our own
//!     exported buffers -> GdkDmabufTexture -> GtkGraphicsOffload
//!   * cpu:    OnPaint -> GdkMemoryTexture
//!
//! Environment knobs (spike only):
//!   SPLASH_FRAMES=auto|cpu          auto: ask CEF for dmabufs (it falls back to
//!                                   CPU frames itself when its GPU cannot share)
//!   SPLASH_OZONE=wayland|headless   Ozone platform for CEF (default wayland)
//!   SPLASH_BEGIN_FRAME=gtk|cef      who paces frames (default: GTK frame clock)
//!   SPLASH_SYNC=finish|flush        how the blit is fenced (default finish)
//!   SPLASH_NO_SANDBOX=1             disable the Chromium sandbox
//!   SPLASH_CEF_FLAGS="--a --b=c"    extra Chromium switches
//!   SPLASH_SCREENSHOT=/path.png     save a GTK render of the window, then quit
//!   SPLASH_SCREENSHOT_DELAY=8       seconds before the screenshot
//!   SPLASH_INPUT_TEST=1             type into the test page through the input path
//!   CEF_PATH=/dir                   CEF resources (libcef.so, paks, locales)

mod cef_app;
mod egl;
mod frames;
mod keys;
mod pump;
mod selftest;
mod view;

use std::process::ExitCode;

use adw::prelude::*;
use cef::ImplCommandLine;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    if argv.iter().any(|a| a == "--selftest-dmabuf") {
        return selftest::run();
    }

    // Every Chromium subprocess re-executes this binary; dispatch those first,
    // before any GTK code runs.
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let args = cef::args::Args::new();
    let Some(cmd) = args.as_cmd_line() else {
        eprintln!("cannot parse command line");
        return ExitCode::FAILURE;
    };
    let is_browser_process = cmd.has_switch(Some(&"type".into())) != 1;
    let mut app = cef_app::new_app();
    let ret = cef::execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    if !is_browser_process {
        return ExitCode::from(ret.clamp(0, 255) as u8);
    }

    let url = argv
        .iter()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_else(default_url);

    if !cef_app::initialize(&args, &mut app) {
        eprintln!("CefInitialize failed");
        return ExitCode::FAILURE;
    }
    pump::start();

    let application = adw::Application::builder()
        .application_id("com.splashos.Browser.RenderSpike")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.connect_activate(move |application| view::build_window(application, &url));
    // GTK must not see Chromium's switches.
    let status = application.run_with_args(&argv[..1]);

    pump::stop();
    cef::shutdown();
    ExitCode::from(status.value().clamp(0, 255) as u8)
}

fn default_url() -> String {
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("test.html");
    format!("file://{}", page.display())
}

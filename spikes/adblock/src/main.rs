//! Spike: Brave's adblock-rust engine in a CEF (Alloy, windowless) browser.
//!
//!   splash-adblock-spike test   [--resources R.json]
//!       local test site (network block/exception/redirect/removeparam,
//!       cosmetic site/generic/dynamic, scriptlets before page scripts, iframes,
//!       cross-site navigation) and a compile check of every scriptlet.
//!   splash-adblock-spike bench  --lists DIR --resources R.json [--ublock DIR]
//!       engine build / serialize / match timings with real lists, no CEF.
//!   splash-adblock-spike browse URL --lists DIR --resources R.json [--ublock DIR]
//!                               [--settle SECONDS] [--no-adblock]
//!       real lists on a real page; prints blocked requests and page state.
//!
//! Lists named ubo-* in --lists are trusted (may use trusted scriptlets).
//! Env: SPLASH_NO_SANDBOX, SPLASH_ADBLOCK_VERBOSE, SPLASH_ADBLOCK_CONSOLE.

mod browser;
mod filters;
mod renderer;
mod server;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use cef::ImplCommandLine;

fn arg(argv: &[String], name: &str) -> Option<String> {
    argv.iter().position(|a| a == name).and_then(|i| argv.get(i + 1)).cloned()
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let args = cef::args::Args::new();
    let Some(cmd) = args.as_cmd_line() else { return ExitCode::FAILURE };
    let is_browser = cmd.has_switch(Some(&"type".into())) != 1;
    let mut app = browser::SplashApp::new();
    if !is_browser {
        let ret = cef::execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
        return ExitCode::from(ret.clamp(0, 255) as u8);
    }

    let mode = argv.get(1).map(String::as_str).unwrap_or("test");
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let resources_path = arg(&argv, "--resources").map(PathBuf::from);
    let ublock = arg(&argv, "--ublock").map(PathBuf::from);
    let resources = || {
        let p = resources_path.clone().expect("--resources <ubo-scriptlets.json> (tools/ubo_resources.py)");
        filters::read_resources(&p, ublock.as_deref())
    };

    match mode {
        "bench" => return bench(&argv, resources()),
        "test" => {
            let port = server::start(here.join("test"));
            let text = std::fs::read_to_string(here.join("test/filters.txt")).unwrap();
            let lists = vec![filters::List { name: "test".into(), text, trusted: false }];
            let built = filters::build(&lists, resources());
            eprintln!("[spike] {}", built.report);
            set_shared(built, Some(format!("MAP *.test 127.0.0.1:{port}")));
            browser::set_mode(browser::Mode::Test {
                pages: vec![
                    "http://site.test/index.html".into(),
                    "http://other.test/page2.html".into(),
                    "http://site.test/compile-check.html".into(),
                ],
            });
        }
        "browse" => {
            let url = argv.get(2).cloned().expect("browse URL");
            let settle = arg(&argv, "--settle").and_then(|s| s.parse::<f64>().ok()).unwrap_or(12.0);
            if argv.iter().any(|a| a == "--no-adblock") {
                let _ = browser::SHARED.set(browser::Shared {
                    engine: None,
                    cosmetic_blob: vec![],
                    resources_json: vec![],
                    host_rules: None,
                });
            } else {
                let lists = filters::read_lists(Path::new(&arg(&argv, "--lists").expect("--lists DIR")), &["ubo-"]);
                let built = filters::build(&lists, resources());
                eprintln!("[spike] {}", built.report);
                set_shared(built, None);
            }
            browser::set_mode(browser::Mode::Browse { url, settle_ms: (settle * 1000.0) as i64 });
        }
        other => {
            eprintln!("unknown mode {other}");
            return ExitCode::FAILURE;
        }
    }

    if !browser::initialize(&args, &mut app) {
        eprintln!("CefInitialize failed");
        return ExitCode::FAILURE;
    }
    cef::run_message_loop();
    let results = browser::take_outcome().unwrap_or_default();
    let elapsed = browser::elapsed();
    cef::shutdown();

    eprintln!("[spike] network: {}", browser::net_summary());
    if mode == "browse" {
        for (url, ty) in browser::NET.lock().unwrap().blocked.iter().take(15) {
            let short: String = url.split('?').next().unwrap_or(url).chars().take(90).collect();
            eprintln!("[spike]   blocked {ty:14} {short}");
        }
    }
    let ok = if mode == "test" { report_test(&results) } else { report_browse(&results) };
    eprintln!("[spike] done in {elapsed:.1} s");
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn set_shared(built: filters::Built, host_rules: Option<String>) {
    let _ = browser::SHARED.set(browser::Shared {
        engine: Some(built.network),
        cosmetic_blob: built.cosmetic_blob,
        resources_json: built.resources_json,
        host_rules,
    });
}

/// (description, page index, JSON pointer, expected value)
const EXPECT: &[(&str, usize, &str, bool)] = &[
    ("network: third-party script blocked", 0, "/adScript", false),
    ("network: $script exception allows script", 0, "/allowedScript", true),
    ("network: image pixel blocked", 0, "/pixel", false),
    ("network: fetch() to tracker blocked", 0, "/xhrBlocked", true),
    ("network: ad iframe blocked", 0, "/adFrameBlocked", true),
    ("network: $redirect=noop.js serves stub (no error, no real script)", 0, "/analyticsStubbed", true),
    ("network: $removeparam strips utm_source, keeps rest", 0, "/removeparam", true),
    ("cosmetic: site-specific selector hidden", 0, "/siteHidden", true),
    ("cosmetic: normal content visible", 0, "/contentVisible", true),
    ("cosmetic: generic class hidden", 0, "/genericClass", true),
    ("cosmetic: generic id hidden", 0, "/genericId", true),
    ("cosmetic: generic class on element added later hidden", 0, "/genericDynamic", true),
    ("cosmetic: generic complex selector hidden", 0, "/genericComplex", true),
    ("scriptlet: set-constant visible to first page script", 0, "/scriptletBeforePage", true),
    ("scriptlet: json-prune strips ad keys from JSON.parse", 0, "/jsonPruned", true),
    ("scriptlet: runs in same-site iframe", 0, "/subframeScriptlet", true),
    ("scriptlet: trusted scriptlet from untrusted list refused", 0, "/untrustedRefused", true),
    ("cross-site: other site's rule applies after process swap", 1, "/promoHidden", true),
    ("cross-site: first site's rules do not leak", 1, "/siteRuleLeak", false),
    ("cross-site: first site's scriptlet does not leak", 1, "/scriptletLeak", false),
];

fn report_test(results: &[serde_json::Value]) -> bool {
    let mut ok = true;
    for (desc, page, ptr, want) in EXPECT {
        let got = results.get(*page).and_then(|r| r.pointer(ptr)).and_then(|v| v.as_bool());
        let pass = got == Some(*want);
        ok &= pass;
        println!("{} {desc}{}", if pass { "PASS" } else { "FAIL" }, if pass { String::new() } else { format!(" (got {got:?})") });
    }
    if std::env::var_os("SPLASH_ADBLOCK_VERBOSE").is_some() {
        for r in results {
            eprintln!("[result] {r}");
        }
    }
    match results.get(2) {
        Some(r) if r.get("compileCheck").is_some() => {
            let bad = r["bad"].as_array().cloned().unwrap_or_default();
            let pass = bad.is_empty();
            ok &= pass;
            println!("{} scriptlet compile check: {} compiled, {} failed", if pass { "PASS" } else { "FAIL" }, r["compiled"], bad.len());
            for b in bad.iter().take(10) {
                println!("     {b}");
            }
        }
        _ => {
            ok = false;
            println!("FAIL scriptlet compile check: no result");
        }
    }
    ok
}

fn report_browse(results: &[serde_json::Value]) -> bool {
    match results.first() {
        Some(r) => {
            println!("{}", serde_json::to_string_pretty(r).unwrap());
            true
        }
        None => {
            println!("no page result");
            false
        }
    }
}

fn bench(argv: &[String], resources: Vec<adblock::resources::Resource>) -> ExitCode {
    let lists = filters::read_lists(Path::new(&arg(argv, "--lists").expect("--lists DIR")), &["ubo-"]);
    let rss0 = rss_kb();
    let built = filters::build(&lists, resources);
    println!("{}", built.report);
    println!("browser engine RSS: +{:.0} MB", (rss_kb() - rss0) as f64 / 1024.0);

    let rss1 = rss_kb();
    let t = Instant::now();
    let res: Vec<u8> = built.resources_json.clone();
    let cosmetic = filters::cosmetic_from_blobs(&built.cosmetic_blob, &res).unwrap();
    println!(
        "renderer: cosmetic engine rebuilt in {:.0} ms, RSS +{:.0} MB",
        t.elapsed().as_secs_f64() * 1e3,
        (rss_kb() - rss1) as f64 / 1024.0
    );

    // Requests built from the lists' own domains, half of them third-party.
    let mut urls = Vec::new();
    for list in &lists {
        for line in list.text.lines().filter(|l| l.starts_with("||")).take(4000) {
            let host: String = line[2..].chars().take_while(|c| c.is_alphanumeric() || *c == '.' || *c == '-').collect();
            if host.contains('.') {
                urls.push(format!("https://{host}/assets/app.js?v=1"));
                urls.push(format!("https://cdn.example.org/{host}/img.png"));
            }
        }
    }
    let requests: Vec<_> = urls
        .iter()
        .enumerate()
        .filter_map(|(i, u)| {
            let ty = if i % 2 == 0 { "script" } else { "image" };
            adblock::request::Request::new(u, "https://www.example.com/", ty, "get").ok()
        })
        .collect();
    let t = Instant::now();
    let blocked = requests.iter().filter(|r| built.network.check_network_request(r).should_block()).count();
    let per = t.elapsed().as_secs_f64() * 1e6 / requests.len() as f64;
    println!("network: {} requests, {blocked} blocked, {per:.2} us/request", requests.len());

    for url in ["https://www.youtube.com/watch?v=dQw4w9WgXcQ", "https://www.theverge.com/", "https://example.com/"] {
        let t = Instant::now();
        let r = cosmetic.url_cosmetic_resources(url);
        println!(
            "cosmetic {url}: {:.2} ms, {} hide selectors, {} B scriptlets, {} procedural (not applied)",
            t.elapsed().as_secs_f64() * 1e3,
            r.hide_selectors.len(),
            r.injected_script.len(),
            r.procedural_actions.len()
        );
    }
    let classes: Vec<String> = (0..500).map(|i| format!("c{i}")).chain(["ad-slot".into(), "adsbygoogle".into()]).collect();
    let ids: Vec<String> = (0..100).map(|i| format!("i{i}")).collect();
    let t = Instant::now();
    let sel = cosmetic.hidden_class_id_selectors(&classes, &ids, &Default::default());
    println!("generic: 502 classes + 100 ids -> {} selectors in {:.2} ms", sel.len(), t.elapsed().as_secs_f64() * 1e3);
    ExitCode::SUCCESS
}

fn rss_kb() -> i64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).map(|l| l.split_whitespace().nth(1).unwrap().parse().unwrap()))
        .unwrap_or(0)
}

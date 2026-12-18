//! Prints what the engine does with a filter list for a page:
//!   check_rules LIST_FILE PAGE_URL [REQUEST_URL TYPE]...
use surf_adblock::{Blocker, Cosmetic, List};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = std::fs::read_to_string(&args[1]).unwrap();
    let page = &args[2];
    let blocker = Blocker::new(&[List { name: "custom".into(), text, trusted: false }], Vec::new());
    for pair in args[3..].chunks(2) {
        println!("{} {} -> {:?}", pair[1], pair[0], blocker.check(&pair[0], page, &pair[1], "get"));
    }
    for a in blocker_procedural(&blocker, page) {
        println!("procedural: {a}");
    }
    let cosmetic = Cosmetic::from_blobs(blocker.cosmetic_blob(), blocker.resources_json()).unwrap();
    let res = cosmetic.page(page);
    println!("hide selectors: {}", res.selectors_json);
    println!(
        "script: {}",
        if res.script.is_empty() { "(none)".to_string() } else { res.script.chars().take(1500).collect() }
    );
}

fn blocker_procedural(blocker: &Blocker, page: &str) -> Vec<String> {
    let cosmetic = Cosmetic::from_blobs(blocker.cosmetic_blob(), blocker.resources_json()).unwrap();
    cosmetic.procedural(page)
}

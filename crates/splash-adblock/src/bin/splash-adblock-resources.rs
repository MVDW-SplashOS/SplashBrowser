//! Writes the complete `resources.json` the browser loads: uBO's scriptlets
//! (converted by tools/ubo_resources.py) plus uBO's redirect resources,
//! assembled from a uBlock Origin checkout.
//!
//!   splash-adblock-resources <ubo-scriptlets.json> <uBlock checkout> <out.json>

use std::path::Path;

use adblock::resources::Resource;
use adblock::resources::resource_assembler::assemble_web_accessible_resources;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, scriptlets, ublock, out] = &args[..] else {
        eprintln!("usage: splash-adblock-resources <ubo-scriptlets.json> <uBlock checkout> <out.json>");
        std::process::exit(2);
    };
    let text = std::fs::read_to_string(scriptlets).expect("read scriptlets");
    let mut resources: Vec<Resource> = serde_json::from_str(&text).expect("parse scriptlets");
    let scriptlet_count = resources.len();
    let ublock = Path::new(ublock);
    resources.extend(assemble_web_accessible_resources(
        &ublock.join("src/web_accessible_resources"),
        &ublock.join("src/js/redirect-resources.js"),
    ));
    std::fs::write(out, serde_json::to_vec(&resources).unwrap()).expect("write");
    println!(
        "{} resources ({scriptlet_count} scriptlets, {} redirect resources)",
        resources.len(),
        resources.len() - scriptlet_count
    );
}

//! Building the two engines from filter lists and resources.
//!
//! The browser process gets the full engine (network rules) and answers every
//! request on Chromium's network thread. Renderers get a cosmetic-only engine,
//! serialized and sent with each browser's creation info, because a sandboxed
//! renderer cannot read files.

use std::path::Path;
use std::time::Instant;

use adblock::lists::{FilterSet, ParseOptions, RuleTypes};
use adblock::resources::{PermissionMask, Resource};
use adblock::Engine;

/// uBO's own lists may use trusted scriptlets (`requiresTrust`), which is
/// how its YouTube rules rewrite player responses. Third-party lists may not.
pub const TRUSTED: PermissionMask = PermissionMask::from_bits(1);

pub struct List {
    pub name: String,
    pub text: String,
    pub trusted: bool,
}

pub struct Built {
    pub network: Engine,
    pub cosmetic_blob: Vec<u8>,
    pub resources_json: Vec<u8>,
    pub report: String,
}

pub fn read_lists(dir: &Path, trusted_prefixes: &[&str]) -> Vec<List> {
    let mut lists: Vec<List> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            let trusted = trusted_prefixes.iter().any(|t| name.starts_with(t));
            List { text: std::fs::read_to_string(&p).unwrap(), name, trusted }
        })
        .collect();
    lists.sort_by(|a, b| a.name.cmp(&b.name));
    lists
}

/// Loads resources: uBO scriptlets (converted by tools/ubo_resources.py) plus,
/// if given, uBO's redirect resources assembled from its source tree.
pub fn read_resources(scriptlets_json: &Path, ublock: Option<&Path>) -> Vec<Resource> {
    let text = std::fs::read_to_string(scriptlets_json)
        .unwrap_or_else(|e| panic!("{}: {e}", scriptlets_json.display()));
    let mut resources: Vec<Resource> = serde_json::from_str(&text).expect("resources json");
    if let Some(ublock) = ublock {
        resources.extend(adblock::resources::resource_assembler::assemble_web_accessible_resources(
            &ublock.join("src/web_accessible_resources"),
            &ublock.join("src/js/redirect-resources.js"),
        ));
    }
    resources
}

fn filter_set(lists: &[List], rule_types: RuleTypes) -> (FilterSet, usize) {
    let mut set = FilterSet::new(false);
    let mut rules = 0;
    for list in lists {
        let opts = ParseOptions {
            rule_types,
            permissions: if list.trusted { TRUSTED } else { PermissionMask::default() },
            ..Default::default()
        };
        set.add_filter_list(list.text.clone(), opts);
        let is_cosmetic = |l: &str| ["##", "#@#", "#?#", "#$#", "#%#"].iter().any(|m| l.contains(m));
        rules += list
            .text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('!') && !l.starts_with('['))
            .filter(|l| !matches!(rule_types, RuleTypes::CosmeticOnly) || is_cosmetic(l))
            .count();
    }
    (set, rules)
}

pub fn build(lists: &[List], resources: Vec<Resource>) -> Built {
    let t = Instant::now();
    let (set, rules) = filter_set(lists, RuleTypes::All);
    let mut network = Engine::new_with_filter_set(set);
    network.use_resources(resources.clone());
    let full_ms = t.elapsed().as_secs_f64() * 1e3;

    let t = Instant::now();
    let (set, cosmetic_rules) = filter_set(lists, RuleTypes::CosmeticOnly);
    let cosmetic = Engine::new_with_filter_set(set);
    let cosmetic_blob = cosmetic.serialize();
    let cosmetic_ms = t.elapsed().as_secs_f64() * 1e3;
    let resources_json = serde_json::to_vec(&resources).unwrap();

    let report = format!(
        "{} lists, {} rules ({} cosmetic), {} resources; full engine {:.0} ms; \
         cosmetic engine {:.0} ms, {:.1} MB serialized; resources {:.1} MB",
        lists.len(),
        rules,
        cosmetic_rules,
        resources.len(),
        full_ms,
        cosmetic_ms,
        cosmetic_blob.len() as f64 / 1e6,
        resources_json.len() as f64 / 1e6,
    );
    Built { network, cosmetic_blob, resources_json, report }
}

/// Renderer side: rebuilds the cosmetic engine from the creation-info blobs.
pub fn cosmetic_from_blobs(blob: &[u8], resources_json: &[u8]) -> Result<Engine, String> {
    let mut engine = Engine::default();
    engine.deserialize(blob).map_err(|e| format!("deserialize: {e:?}"))?;
    let resources: Vec<Resource> =
        serde_json::from_slice(resources_json).map_err(|e| format!("resources: {e}"))?;
    engine.use_resources(resources);
    Ok(engine)
}

/// Chromium resource type -> adblock request type. `None` = do not filter.
pub fn request_type(rt: cef::sys::cef_resource_type_t) -> Option<&'static str> {
    use cef::sys::cef_resource_type_t as R;
    Some(match rt {
        R::RT_MAIN_FRAME => return None,
        R::RT_SUB_FRAME => "sub_frame",
        R::RT_STYLESHEET => "stylesheet",
        R::RT_SCRIPT | R::RT_WORKER | R::RT_SHARED_WORKER | R::RT_SERVICE_WORKER => "script",
        R::RT_IMAGE | R::RT_FAVICON => "image",
        R::RT_FONT_RESOURCE => "font",
        R::RT_OBJECT | R::RT_PLUGIN_RESOURCE => "object",
        R::RT_MEDIA => "media",
        R::RT_XHR => "xmlhttprequest",
        R::RT_PING => "ping",
        R::RT_CSP_REPORT => "csp_report",
        _ => "other",
    })
}

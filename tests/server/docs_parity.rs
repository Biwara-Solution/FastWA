use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use fastwa_server::metrics;
use fastwa_tests::rig::rig;

const DOCS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/api");
const METHOD_FIELDS: [(&str, &str); 5] = [
    ("get", "GET"),
    ("post", "POST"),
    ("put", "PUT"),
    ("delete", "DELETE"),
    ("patch", "PATCH"),
];
const HTTP_METHODS: [&str; 5] = ["GET", "POST", "PUT", "DELETE", "PATCH"];

fn routes_of(router: &axum::Router) -> BTreeSet<(String, String)> {
    let shown = format!("{router:?}");
    let (method_table, path_table) = shown.split_once("node: Node").unwrap();
    let mut paths: HashMap<&str, &str> = HashMap::new();
    for chunk in path_table.split("RouteId(").skip(1) {
        if let Some((id, rest)) = chunk.split_once("): \"") {
            paths
                .entry(id)
                .or_insert_with(|| rest.split('"').next().unwrap());
        }
    }
    let mut found = BTreeSet::new();
    for chunk in method_table.split("RouteId(").skip(1) {
        let id = chunk.split(')').next().unwrap();
        let path = paths[id];
        for (field, method) in METHOD_FIELDS {
            if chunk.contains(&format!(" {field}: Route")) {
                found.insert((method.to_owned(), path.to_owned()));
            }
        }
    }
    found
}

fn heading_levels(lines: &[&str]) -> Vec<usize> {
    let mut inside_fence = false;
    lines
        .iter()
        .map(|line| {
            if line.starts_with("```") {
                inside_fence = !inside_fence;
            }
            if inside_fence {
                0
            } else {
                line.chars().take_while(|c| *c == '#').count()
            }
        })
        .collect()
}

fn documented_sections() -> HashMap<(String, String), String> {
    let mut sections = HashMap::new();
    for entry in fs::read_dir(Path::new(DOCS_DIR)).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let levels = heading_levels(&lines);
        for (index, line) in lines.iter().enumerate() {
            let level = levels[index];
            if level == 0 {
                continue;
            }
            let end = (index + 1..lines.len())
                .find(|next| levels[*next] != 0 && levels[*next] <= level)
                .unwrap_or(lines.len());
            let body = lines[index + 1..end].join(
                "
",
            );
            let mut method = None;
            for token in line[level..].split(|c: char| c.is_whitespace() || c == ',') {
                let token = token.trim_matches('`');
                if HTTP_METHODS.contains(&token) {
                    method = Some(token);
                } else if let (Some(method), true) = (method, token.starts_with('/')) {
                    sections.insert((method.to_owned(), token.to_owned()), body.clone());
                }
            }
        }
    }
    sections
}

#[tokio::test]
async fn every_route_has_a_documented_request_response_and_errors() {
    let rig = rig(false).await;
    let mut routes = routes_of(&rig.router);
    routes.extend(routes_of(&metrics::router(rig.state.clone())));
    assert!(routes.len() >= 40, "{routes:?}");
    let sections = documented_sections();

    let mut gaps = Vec::new();
    for (method, path) in &routes {
        let Some(body) = sections.get(&(method.clone(), path.clone())) else {
            gaps.push(format!("{method} {path}: no heading in docs/api"));
            continue;
        };
        if !body.contains("Request") {
            gaps.push(format!("{method} {path}: no request"));
        }
        if !body.contains("Response `2") {
            gaps.push(format!("{method} {path}: no success response"));
        }
        if !body.contains("| Status |") && !body.contains("Errors:") {
            gaps.push(format!("{method} {path}: no errors"));
        }
    }
    assert!(gaps.is_empty(), "{gaps:#?}");
}

#[test]
fn the_operations_page_has_the_upgrade_runbook() {
    let text = fs::read_to_string(Path::new(DOCS_DIR).join("../operations.md")).unwrap();
    assert!(text.contains("## Upgrade a worker"));
    assert!(text.contains("Rollback: stop the worker"));
    assert!(text.contains("## Migrations"));
}

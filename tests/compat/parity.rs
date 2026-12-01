use std::collections::{BTreeSet, HashMap};

use fastwa_server::unsupported::is_not_provided;
use fastwa_tests::rig::rig;

const WAHA_ROUTES: &str = include_str!("waha_routes.txt");
const METHOD_FIELDS: [(&str, &str); 5] = [
    ("get", "GET"),
    ("post", "POST"),
    ("put", "PUT"),
    ("delete", "DELETE"),
    ("patch", "PATCH"),
];

fn generic(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            if segment.starts_with('{') {
                "{}"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn served(router: &axum::Router) -> BTreeSet<(String, String)> {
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
        for (field, method) in METHOD_FIELDS {
            if chunk.contains(&format!(" {field}: Route")) {
                found.insert((method.to_owned(), generic(paths[id])));
            }
        }
    }
    found
}

#[tokio::test]
async fn every_waha_route_is_served_or_listed_as_not_provided() {
    let rig = rig(false).await;
    let served = served(&rig.router);
    let gaps: Vec<&str> = WAHA_ROUTES
        .lines()
        .filter(|line| {
            let (method, path) = line.split_once(' ').unwrap();
            let concrete = path.replace("{}", "x");
            !served.contains(&(method.to_owned(), path.to_owned()))
                && !is_not_provided(method, &concrete)
        })
        .collect();
    assert!(gaps.is_empty(), "{gaps:#?}");
}

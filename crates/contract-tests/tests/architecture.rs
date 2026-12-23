//! Checks which crate may depend on which. The layers are those of
//! `.claude/skills/architecture-map/map.json`.

use std::process::Command;

use serde_json::{json, Value};
use Layer::{App, Application, Domain, Driven, Driving, Tests, UiCore};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    Domain,
    Application,
    UiCore,
    Driving,
    Driven,
    App,
    /// Test doubles and tests. No shipped code may depend on them.
    Tests,
}

const LAYERS: [(&str, Layer); 12] = [
    ("stitch-domain", Domain),
    ("stitch-application", Application),
    ("stitch-ui-core", UiCore),
    ("stitch-vision", Driven),
    ("stitch-imaging", Driven),
    ("stitch-storage", Driven),
    ("stitch-renderer-wgpu", Driven),
    ("stitch-agent", Driving),
    ("stitch-ui-egui", Driving),
    ("ducttape", App),
    ("stitch-testkit", Tests),
    ("stitch-contract-tests", Tests),
];

/// Accepted edges between crates that their layers do not allow.
const EXCEPTIONS: [(&str, &str); 2] = [
    // The ports for settings and agents are in the application crate.
    ("stitch-storage", "stitch-application"),
    // The window hands its render pass to the preview renderer.
    ("stitch-ui-egui", "stitch-renderer-wgpu"),
];

impl Layer {
    fn of(name: &str) -> Option<Self> {
        let known = LAYERS.iter().find(|(known, _)| *known == name);
        known.map(|(_, layer)| *layer)
    }

    /// The layers that shipped code of this layer may use.
    fn allowed(self) -> &'static [Self] {
        match self {
            Domain => &[],
            Application | Driven | Tests => &[Domain],
            UiCore => &[Domain, Application],
            Driving => &[Domain, Application, UiCore],
            App => &[Domain, Application, UiCore, Driving, Driven],
        }
    }

    /// The layers that only the tests of this layer may use.
    fn allowed_in_tests(self) -> &'static [Self] {
        match self {
            Tests => &[Application, UiCore, Driving, Driven, Tests],
            _ => &[Driven, Tests],
        }
    }

    /// The external crates that shipped code of an inner layer may use: no
    /// user interface, image format, GPU or serialization. `None` is any.
    fn external(self) -> Option<&'static [&'static str]> {
        match self {
            Domain => Some(&["rayon", "thiserror"]),
            Application => Some(&["log", "nalgebra", "rayon", "thiserror"]),
            UiCore => Some(&["log"]),
            Driving | Driven | App | Tests => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Violation {
    NoLayer(String),
    Forbidden { from: String, to: String },
}

/// Every break of the rules in the output of `cargo metadata`. It lists
/// target-specific and optional dependencies like all others.
fn violations(metadata: &Value) -> Vec<Violation> {
    let mut found = Vec::new();
    for package in metadata["packages"].as_array().unwrap() {
        let from = package["name"].as_str().unwrap();
        let Some(layer) = Layer::of(from) else {
            found.push(Violation::NoLayer(from.to_owned()));
            continue;
        };
        for dependency in package["dependencies"].as_array().unwrap() {
            let to = dependency["name"].as_str().unwrap();
            // The kind of a normal dependency is null.
            let only_tests = dependency["kind"] == "dev";
            let allowed = match Layer::of(to) {
                Some(target) => {
                    layer.allowed().contains(&target)
                        || only_tests && layer.allowed_in_tests().contains(&target)
                        || EXCEPTIONS.contains(&(from, to))
                }
                // A crate of this repository that has no layer.
                None if !dependency["path"].is_null() => false,
                None => only_tests || layer.external().is_none_or(|names| names.contains(&to)),
            };
            if !allowed {
                found.push(Violation::Forbidden {
                    from: from.to_owned(),
                    to: to.to_owned(),
                });
            }
        }
    }
    found
}

fn workspace() -> Value {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version=1", "--offline"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn crates_depend_only_on_allowed_layers() {
    assert_eq!(violations(&workspace()), []);
}

#[test]
fn layers_and_exceptions_name_only_what_exists() {
    let workspace = workspace();
    let packages = workspace["packages"].as_array().unwrap();
    let package = |name| packages.iter().find(|package| package["name"] == name);
    for (name, _) in LAYERS {
        assert!(package(name).is_some(), "{name} is gone");
    }
    for (from, to) in EXCEPTIONS {
        let dependencies = package(from).unwrap()["dependencies"].as_array().unwrap();
        let used = dependencies
            .iter()
            .any(|dependency| dependency["name"] == to && dependency["kind"] != "dev");
        assert!(used, "{from} no longer needs {to}");
    }
}

/// A workspace where `from` has one dependency.
fn edge(from: &str, to: &str, kind: Option<&str>) -> Value {
    let path = to.starts_with("stitch-").then_some("/somewhere");
    let dependency = json!({ "name": to, "kind": kind, "path": path, "target": null });
    json!({ "packages": [{ "name": from, "dependencies": [dependency] }] })
}

#[test]
fn forbidden_dependencies_are_found() {
    for (from, to, kind) in [
        ("stitch-domain", "stitch-application", None),
        ("stitch-application", "stitch-imaging", None),
        ("stitch-ui-core", "stitch-storage", None),
        ("stitch-ui-core", "stitch-ui-egui", None),
        ("stitch-agent", "stitch-storage", None),
        ("stitch-agent", "stitch-ui-egui", None),
        ("stitch-imaging", "stitch-storage", None),
        ("stitch-imaging", "stitch-application", None),
        // Shipped code never uses the test doubles.
        ("ducttape", "stitch-testkit", None),
        ("stitch-storage", "stitch-testkit", Some("build")),
        ("stitch-domain", "stitch-vision", Some("build")),
        // Tests do not reach outward past the adapters they need.
        ("stitch-ui-core", "stitch-ui-egui", Some("dev")),
        ("stitch-contract-tests", "ducttape", Some("dev")),
        // The inner layers stay free of frameworks and formats.
        ("stitch-domain", "image", None),
        ("stitch-domain", "log", None),
        ("stitch-application", "serde_json", None),
        ("stitch-application", "cc", Some("build")),
        ("stitch-ui-core", "egui", None),
        // A crate of this repository without a layer.
        ("ducttape", "stitch-new", None),
    ] {
        let forbidden = Violation::Forbidden {
            from: from.to_owned(),
            to: to.to_owned(),
        };
        assert_eq!(violations(&edge(from, to, kind)), [forbidden]);
    }
}

#[test]
fn a_dependency_for_one_system_counts() {
    let mut workspace = edge("stitch-ui-core", "muda", None);
    workspace["packages"][0]["dependencies"][0]["target"] = json!("cfg(target_os = \"macos\")");
    assert_eq!(violations(&workspace).len(), 1);
}

#[test]
fn a_crate_without_a_layer_is_found() {
    let workspace = edge("stitch-new", "stitch-domain", None);
    let missing = Violation::NoLayer("stitch-new".to_owned());
    assert_eq!(violations(&workspace), [missing]);
}

#[test]
fn allowed_dependencies_pass() {
    for (from, to, kind) in [
        ("stitch-application", "stitch-domain", None),
        ("stitch-ui-core", "stitch-storage", Some("dev")),
        ("stitch-ui-core", "stitch-testkit", Some("dev")),
        ("stitch-ui-core", "tempfile", Some("dev")),
        ("stitch-imaging", "image", None),
        ("ducttape", "stitch-vision", None),
    ] {
        assert_eq!(violations(&edge(from, to, kind)), []);
    }
}

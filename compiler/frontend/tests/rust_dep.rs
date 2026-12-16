#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

use frontend::deplock::{LockedPackage, ProjectDepLock};
use frontend::project::{self, DependencySpec, Manifest, ProjectConfig, RustSource};
use frontend::rustdep::graph::{
    self, BRIDGE_ABI_VERSION, RUST_GRAPH_VERSION, RustGraph, RustPackage,
};

fn load(src: &str) -> ProjectConfig {
    let dir = scratch::dir("rust-dep");
    std::fs::write(dir.join("Project.config"), src).unwrap();
    project::ProjectConfig::load_from_dir(&dir).unwrap().map(|c| (*c).clone()).unwrap()
}

const BASE: &str = r#"export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: {
        serde: { rust: "1" },
        wgpu: { rust: "0.20", features: ["trace", "wgsl-in"], default_features: false },
        parley: { rust: { git: "https://github.com/linebender/parley", rev: "abc123" }, features: ["std"] }
    }
}
"#;

#[test]
fn parses_rust_dependencies() {
    let config = load(BASE);
    assert_eq!(
        config.dependencies["serde"],
        DependencySpec::Rust {
            package: None,
            source: RustSource::CratesIo,
            version: Some("1".to_string()),
            features: Vec::new(),
            default_features: true,
            async_promise: true,
            main_class: None,
            opaque_paths: std::collections::BTreeMap::new(),
            opaque_constructors: std::collections::BTreeMap::new(),
            opaque_methods: std::collections::BTreeMap::new(),
            link: frontend::license::LinkPreference::Auto,
        }
    );
    assert_eq!(
        config.dependencies["wgpu"],
        DependencySpec::Rust {
            package: None,
            source: RustSource::CratesIo,
            version: Some("0.20".to_string()),
            features: vec!["trace".to_string(), "wgsl-in".to_string()],
            default_features: false,
            async_promise: true,
            main_class: None,
            opaque_paths: std::collections::BTreeMap::new(),
            opaque_constructors: std::collections::BTreeMap::new(),
            opaque_methods: std::collections::BTreeMap::new(),
            link: frontend::license::LinkPreference::Auto,
        }
    );
    assert_eq!(
        config.dependencies["parley"],
        DependencySpec::Rust {
            package: None,
            source: RustSource::Git {
                url: "https://github.com/linebender/parley".to_string(),
                rev: Some("abc123".to_string()),
            },
            version: None,
            features: vec!["std".to_string()],
            default_features: true,
            async_promise: true,
            main_class: None,
            opaque_paths: std::collections::BTreeMap::new(),
            opaque_constructors: std::collections::BTreeMap::new(),
            opaque_methods: std::collections::BTreeMap::new(),
            link: frontend::license::LinkPreference::Auto,
        }
    );
}

#[test]
fn parses_registry_rust_dependency() {
    let config = load(
        "export default { project: { name: \"app\", version: \"0.1.0\" }, dependencies: { inner: { rust: \"2\", registry: \"private\" } } }\n",
    );
    assert_eq!(
        config.dependencies["inner"],
        DependencySpec::Rust {
            package: None,
            source: RustSource::Registry("private".to_string()),
            version: Some("2".to_string()),
            features: Vec::new(),
            default_features: true,
            async_promise: true,
            main_class: None,
            opaque_paths: std::collections::BTreeMap::new(),
            opaque_constructors: std::collections::BTreeMap::new(),
            opaque_methods: std::collections::BTreeMap::new(),
            link: frontend::license::LinkPreference::Auto,
        }
    );
}

#[test]
fn rust_opaque_paths_parse_and_round_trip() {
    let src = r#"export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: { vello_cpu: { rust: "0.4", opaquePaths: { Rect: "crate::vello_cpu::Rect", BlendMode: "crate::vello_cpu::BlendMode" } } }
}
"#;
    let config = load(src);
    let DependencySpec::Rust { opaque_paths, .. } = &config.dependencies["vello_cpu"] else {
        panic!("expected rust dependency");
    };
    let expected: std::collections::BTreeMap<String, String> = [
        ("BlendMode".to_string(), "crate::vello_cpu::BlendMode".to_string()),
        ("Rect".to_string(), "crate::vello_cpu::Rect".to_string()),
    ]
    .into_iter()
    .collect();
    assert_eq!(opaque_paths, &expected);
    let manifest = Manifest { project: Some(std::sync::Arc::new(config)), workspace: None };
    let text = project::manifest_to_rnx(&manifest);
    assert!(
        text.contains("opaquePaths: { BlendMode: \"crate::vello_cpu::BlendMode\", Rect: \"crate::vello_cpu::Rect\" }"),
        "{text}"
    );
    let dir = scratch::dir("rust-dep-opaque-roundtrip");
    std::fs::write(dir.join("Project.config"), &text).unwrap();
    let again = project::ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
    assert_eq!(again.dependencies, manifest.project.unwrap().dependencies);
}

#[test]
fn opaque_paths_change_the_request_descriptor() {
    let src = concat!(
        "export default { project: { name: \"app\", version: \"0.1.0\" }, ",
        "dependencies: { vello_cpu: { rust: \"0.4\", opaquePaths: { Rect: \"crate::vello_cpu::Rect\", BlendMode: \"crate::vello_cpu::BlendMode\" } } } }\n",
    );
    let config = load(src);
    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    assert_eq!(
        requests[0].opaque_paths.get("Rect").map(String::as_str),
        Some("crate::vello_cpu::Rect")
    );
    let descriptor = requests[0].descriptor();
    assert!(descriptor.contains(":opaque[BlendMode]=crate::vello_cpu::BlendMode"), "{descriptor}");
    assert!(descriptor.find("BlendMode").unwrap() < descriptor.find("Rect").unwrap(), "{descriptor}");
    let mut changed = config.clone();
    let DependencySpec::Rust { opaque_paths, .. } = changed.dependencies.get_mut("vello_cpu").unwrap() else {
        panic!("expected rust dependency");
    };
    opaque_paths.insert("Rect".to_string(), "crate::vello_cpu::OtherRect".to_string());
    let altered = graph::requests_from_config(&changed, std::path::Path::new("/tmp/pkg"));
    assert_ne!(descriptor, altered[0].descriptor());
}

#[test]
fn shims_key_parses_round_trips_and_rejects_non_string() {
    let src = r#"export default {
    project: { name: "app", version: "0.1.0" },
    shims: "src/shims.rnx",
    dependencies: { vello_cpu: { rust: "0.4" } }
}
"#;
    let config = load(src);
    assert_eq!(config.shims.as_deref(), Some("src/shims.rnx"));
    let manifest = Manifest { project: Some(std::sync::Arc::new(config)), workspace: None };
    let text = project::manifest_to_rnx(&manifest);
    assert!(text.contains("shims: \"src/shims.rnx\""), "{text}");
    let dir = scratch::dir("rust-dep-shims-roundtrip");
    std::fs::write(dir.join("Project.config"), &text).unwrap();
    let again = project::ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
    assert_eq!(again.shims.as_deref(), Some("src/shims.rnx"));

    let bad = r#"export default {
    project: { name: "app", version: "0.1.0" },
    shims: 3
}
"#;
    let dir = scratch::dir("rust-dep-shims-bad");
    std::fs::write(dir.join("Project.config"), bad).unwrap();
    let err = project::ProjectConfig::load_from_dir(&dir).unwrap_err();
    assert!(err.message.contains("`shims` must be a string"), "{err:?}");
}

#[test]
fn shim_imports_merge_into_rust_requests() {
    let dir = scratch::dir("rust-dep-shim-merge");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Project.config"),
        "export default {\n    project: { name: \"app\", version: \"0.1.0\" },\n    shims: \"src/shims.rnx\",\n    dependencies: { vello_cpu: { rust: \"0.4\" } }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/shims.rnx"),
        "import { Rect } from rust \"vello_cpu::kurbo\"\nimport { Color } from rust \"vello_cpu::peniko\"\nimport { fn fromRgba8(r: U8, g: U8, b: U8, a: U8): Color as Color.fromRgba8 } from rust \"vello_cpu::peniko\"\nexport * from rust \"vello_cpu::kurbo\"\n",
    )
    .unwrap();
    let config = project::ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
    let requests = graph::requests_from_config(&config, &dir);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].opaque_paths.get("Rect").map(String::as_str),
        Some("crate::vello_cpu::kurbo::Rect")
    );
    assert_eq!(
        requests[0].opaque_paths.get("Color").map(String::as_str),
        Some("crate::vello_cpu::peniko::Color")
    );
    let constructors = requests[0].opaque_constructors();
    assert_eq!(
        constructors.get("Color").and_then(|m| m.get("fromRgba8")).map(String::as_str),
        Some("fn(r: u8, g: u8, b: u8, a: u8) -> Self")
    );
    let descriptor = requests[0].descriptor();
    assert!(descriptor.contains(":opaque[Rect]=crate::vello_cpu::kurbo::Rect"), "{descriptor}");
    assert!(descriptor.contains(":ctor[Color.fromRgba8]=fn(r: u8, g: u8, b: u8, a: u8) -> Self"), "{descriptor}");
}

#[test]
fn opaque_constructors_parse_round_trip_and_reach_bridge_inputs() {
    let src = r#"export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: { vello_cpu: { rust: "0.4", opaquePaths: { Rect: "crate::vello_cpu::Rect" }, opaqueConstructors: { Rect: { new: "fn(x0: f64, y0: f64, x1: f64, y1: f64) -> Self" } } } }
}
"#;
    let config = load(src);
    let DependencySpec::Rust { opaque_constructors, .. } = &config.dependencies["vello_cpu"] else {
        panic!("expected rust dependency");
    };
    let signature = "fn(x0: f64, y0: f64, x1: f64, y1: f64) -> Self";
    assert_eq!(
        opaque_constructors.get("Rect").and_then(|methods| methods.get("new")).map(String::as_str),
        Some(signature)
    );
    let manifest = Manifest { project: Some(std::sync::Arc::new(config.clone())), workspace: None };
    let text = project::manifest_to_rnx(&manifest);
    assert!(text.contains("opaqueConstructors: { Rect: { new:"), "{text}");
    let dir = scratch::dir("rust-dep-opaque-constructors-roundtrip");
    std::fs::write(dir.join("Project.config"), &text).unwrap();
    let again = project::ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
    assert_eq!(again.dependencies, manifest.project.unwrap().dependencies);

    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    let descriptor = requests[0].descriptor();
    assert!(descriptor.contains(&format!(":ctor[Rect.new]={signature}")), "{descriptor}");
    let inputs = frontend::rustdep::bridge::BridgeInputs {
        requests,
        rustc_version: "1.100.1".to_string(),
        llvm_version: "23.1".to_string(),
        host: "x86_64-unknown-linux-gnu".to_string(),
        profile: frontend::rustdep::bridge::BridgeProfile::Dev,
        lto: frontend::rustdep::bridge::LtoMode::Off,
        used_symbols: Vec::new(),
        native_trace: false,
        jobs: 0,
    };
    assert_eq!(
        inputs.opaque_constructors_by_module()["vello_cpu"]["Rect"]["new"],
        signature
    );
    let paths = inputs.opaque_paths_by_module();
    assert_eq!(paths["vello_cpu"]["Rect"], "crate::vello_cpu::Rect");
    assert!(!paths["vello_cpu"].contains_key("@opaqueConstructors"));
}

#[test]
fn opaque_constructor_buffer_signature_round_trips_and_changes_descriptor() {
    let signature = "fn(width: u16, height: u16, buf: &mut [u8]) -> Option<Self>";
    let src = format!(
        "export default {{\n    project: {{ name: \"app\", version: \"0.1.0\" }},\n    dependencies: {{ tiny_skia: {{ rust: \"0.4\", opaquePaths: {{ PixmapMut: \"crate::tiny_skia::PixmapMut\" }}, opaqueConstructors: {{ PixmapMut: {{ new: \"{signature}\" }} }} }} }}\n}}\n"
    );
    let config = load(&src);
    let DependencySpec::Rust { opaque_constructors, .. } = &config.dependencies["tiny_skia"] else {
        panic!("expected rust dependency");
    };
    assert_eq!(
        opaque_constructors.get("PixmapMut").and_then(|methods| methods.get("new")).map(String::as_str),
        Some(signature)
    );
    let manifest = Manifest { project: Some(std::sync::Arc::new(config.clone())), workspace: None };
    let text = project::manifest_to_rnx(&manifest);
    let dir = scratch::dir("rust-dep-pixmap-constructor-roundtrip");
    std::fs::write(dir.join("Project.config"), &text).unwrap();
    let again = project::ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
    assert_eq!(again.dependencies, config.dependencies.clone());

    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    let descriptor = requests[0].descriptor();
    assert!(descriptor.contains(&format!(":ctor[PixmapMut.new]={signature}")), "{descriptor}");
}

#[test]
fn opaque_constructors_change_the_request_descriptor() {
    let src = r#"export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: { vello_cpu: { rust: "0.4", opaqueConstructors: { Rect: { new: "fn(x: f64) -> Self" } } } }
}
"#;
    let config = load(src);
    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    let before = requests[0].descriptor();
    let mut changed = config.clone();
    let DependencySpec::Rust { opaque_constructors, .. } = changed.dependencies.get_mut("vello_cpu").unwrap() else {
        panic!("expected rust dependency");
    };
    opaque_constructors
        .get_mut("Rect")
        .unwrap()
        .insert("new".to_string(), "fn(x: f64, y: f64) -> Self".to_string());
    let altered = graph::requests_from_config(&changed, std::path::Path::new("/tmp/pkg"));
    assert_ne!(before, altered[0].descriptor());
}

#[test]
fn package_alias_selects_the_cargo_crate_name() {
    let config = load(
        "export default { project: { name: \"app\", version: \"0.1.0\" }, dependencies: { serde: { rust: \"1\", package: \"serde_crate\" } } }\n",
    );
    let DependencySpec::Rust { package, .. } = &config.dependencies["serde"] else {
        panic!("expected rust dependency");
    };
    assert_eq!(package.as_deref(), Some("serde_crate"));
    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    assert_eq!(requests[0].name, "serde");
    assert_eq!(requests[0].cargo_name, "serde_crate");
}

#[test]
fn rejects_monomorph_declarations() {
    let dir = scratch::dir("rust-dep-monomorph");
    std::fs::write(
        dir.join("Project.config"),
        "export default { project: { name: \"app\", version: \"0.1.0\" }, dependencies: { probe: { rust: \"1\", monomorphs: [[\"i32\"]] } } }\n",
    )
    .unwrap();
    let err = project::ProjectConfig::load_from_dir(&dir).unwrap_err();
    assert!(err.message.contains("is no longer supported"), "{err:?}");
}

#[test]
fn rejects_invalid_rust_declarations() {
    let cases = [
        ("{ rust: \"1\", path: \"../x\" }", "cannot mix"),
        ("{ rust: \"1\", native: \"z\" }", "cannot mix"),
        ("{ rust: \"1\", rev: \"abc\" }", "requires a `git` source"),
        ("{ rust: \"1\", git: \"u\", registry: \"r\" }", "cannot combine"),
        ("{ rust: \"1\", features: [1] }", "non-empty strings"),
        ("{ rust: \"1\", default_features: \"yes\" }", "must be a boolean"),
        ("{ rust: \"1\", link: \"dynamic\" }", "link statically"),
        ("{ rust: { git: \"u\", branch: \"main\" } }", "unknown rust field"),
        ("{ rust: { version: \"1\" }, registry: \"r\" }", "not next to it"),
        ("{ rust: \"1\", package: \"bad name\" }", "non-empty crate name"),
        ("{ rust: \"1\", monomorphs: [[]] }", "is no longer supported"),
        ("{ rust: \"1\", monomorphs: [\"i32\"] }", "is no longer supported"),
        ("{ rust: \"1\", opaquePaths: { Rect: 1 } }", "opaquePaths.Rect"),
        ("{ rust: \"1\", opaquePaths: [] }", "`opaquePaths` must be an object"),
        ("{ rust: \"1\", opaqueConstructors: [] }", "`opaqueConstructors` must be an object"),
        ("{ rust: \"1\", opaqueConstructors: { Rect: { new: 1 } } }", "opaqueConstructors.Rect.new"),
        ("{ rust: \"1\", opaqueConstructors: { Rect: { new: \"fn(x: i32) -> Self\" } } }", "unsupported parameter type `i32`"),
        ("{ rust: \"1\", opaqueConstructors: { Rect: { new: \"fn(x: f64) -> Rect\" } } }", "must return `Self`"),
        ("{ rust: \"1\", opaqueConstructors: { Rect: { new: \"fn(w: u16) -> Option<Rect>\" } } }", "must return `Self`"),
        ("{ rust: \"1\", opaqueConstructors: { Rect: { new: \"fn(buf: Vec<u8>) -> Self\" } } }", "unsupported parameter type `Vec<u8>`"),
    ];
    for (decl, expected) in cases {
        let src = format!(
            "export default {{ project: {{ name: \"app\", version: \"0.1.0\" }}, dependencies: {{ dep: {decl} }} }}\n"
        );
        let dir = scratch::dir("rust-dep-bad");
        std::fs::write(dir.join("Project.config"), &src).unwrap();
        let error = project::ProjectConfig::load_from_dir(&dir).unwrap_err();
        assert!(
            error.message.contains(expected),
            "{decl}: expected `{expected}`, got {}",
            error.message
        );
    }
}

#[test]
fn manifest_round_trips_rust_dependencies() {
    let config = load(BASE);
    let manifest = Manifest { project: Some(std::sync::Arc::new(config)), workspace: None };
    let text = project::manifest_to_rnx(&manifest);
    assert!(text.contains("rust: \"1\""));
    assert!(text.contains("features: [\"trace\", \"wgsl-in\"]"));
    let dir = scratch::dir("rust-dep-roundtrip");
    std::fs::write(dir.join("Project.config"), &text).unwrap();
    let again = project::ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
    assert_eq!(again.dependencies, manifest.project.unwrap().dependencies);
}

fn graph() -> RustGraph {
    RustGraph {
        version: RUST_GRAPH_VERSION,
        packages: vec![
            RustPackage {
                name: "serde".to_string(),
                version: "1.0.228".to_string(),
                source: "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                checksum: Some("abc".to_string()),
                features: vec!["derive".to_string()],
            },
            RustPackage {
                name: "wgpu".to_string(),
                version: "0.20.1".to_string(),
                source: "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                checksum: None,
                features: vec!["trace".to_string(), "wgsl-in".to_string()],
            },
            RustPackage {
                name: "parley".to_string(),
                version: "0.5.0".to_string(),
                source: "git+https://github.com/linebender/parley?rev=abc123#abc123".to_string(),
                checksum: None,
                features: vec!["std".to_string()],
            },
        ],
        cargo_lock_digest: "sha256:deadbeef".to_string(),
        rustc_version: "1.100.1".to_string(),
        llvm_version: "23.1".to_string(),
        bridge_abi: BRIDGE_ABI_VERSION,
        artifact_digest: Some(format!("sha256:{}", "ab".repeat(32))),
        surface_digests: [("parley".to_string(), "abcdef0123456789".to_string())].into_iter().collect(),
    }
}

#[test]
fn deplock_embeds_and_parses_rust_graph() {
    let lock = ProjectDepLock {
        version: frontend::deplock::LOCK_VERSION,
        grants: vec![],
        grants_hash: Some(frontend::deplock::grants_hash_of(&std::collections::BTreeSet::new())),
        packages: vec![LockedPackage {
            name: "app".to_string(),
            alias: None,
            version: "0.1.0".to_string(),
            source: "root".to_string(),
            checksum: "0".repeat(64),
            artifact_digest: None,
            license: None,
            link: None,
            dependencies: Vec::new(),
            tier: "pure".to_string(),
            requires: Vec::new(),
            effective_requires: Vec::new(),
            dynamic_requires: Vec::new(),
        }],
        sysroots: Default::default(),
        rust: Some(graph()),
    };
    let text = lock.to_rnx();
    assert!(text.contains("rust: {"));
    assert!(text.contains("cargoLockDigest: \"sha256:deadbeef\""));
    assert!(text.contains(&format!("bridgeAbi: {BRIDGE_ABI_VERSION}")));
    let parsed = ProjectDepLock::parse(&text).unwrap();
    assert_eq!(parsed.rust, Some(graph()));
}

#[test]
fn rust_graph_verifies_requests_and_detects_drift() {
    let config = load(BASE);
    assert!(graph::verify_rust_graph(&config, std::path::Path::new("/tmp/pkg"), Some(&graph())).is_ok());
    assert!(graph::verify_rust_graph(&config, std::path::Path::new("/tmp/pkg"), None).is_err());
    let mut stale = graph();
    stale.packages.remove(1);
    let error = graph::verify_rust_graph(&config, std::path::Path::new("/tmp/pkg"), Some(&stale)).unwrap_err();
    assert!(error.message.contains("wgpu"));
    let mut no_feature = graph();
    no_feature.packages[1].features.clear();
    let error = graph::verify_rust_graph(&config, std::path::Path::new("/tmp/pkg"), Some(&no_feature)).unwrap_err();
    assert!(error.message.contains("feature `trace`"));
}

#[test]
fn rust_graph_rejects_a_malformed_artifact_digest() {
    let config = load(BASE);
    let mut drifted = graph();
    drifted.artifact_digest = Some("latest".to_string());
    let error =
        graph::verify_rust_graph(&config, std::path::Path::new("/tmp/pkg"), Some(&drifted))
            .unwrap_err();
    assert!(error.message.contains("artifactDigest"));
    let mut pinned = graph();
    pinned.artifact_digest = Some(format!("sha256:{}", "ab".repeat(32)));
    assert!(graph::verify_rust_graph(&config, std::path::Path::new("/tmp/pkg"), Some(&pinned)).is_ok());
}

#[test]
fn rust_path_source_parses_roundtrips_and_keeps_the_package_root() {
    let dir = scratch::dir("rust-dep-path");
    let src = "export default {\n    project: { name: \"app\", version: \"0.1.0\" },\n    dependencies: { cpu: { rust: { path: \"wrappers/cpu\" }, package: \"cpu-cabi\" } }\n}\n";
    std::fs::write(dir.join("Project.config"), src).unwrap();
    let manifest = project::load_manifest(&dir).unwrap().unwrap();
    let DependencySpec::Rust { source, package, .. } = &manifest.project.as_ref().unwrap().dependencies["cpu"] else {
        panic!("expected rust dependency");
    };
    assert_eq!(*source, RustSource::Path { path: std::path::PathBuf::from("wrappers/cpu") });
    assert_eq!(package.as_deref(), Some("cpu-cabi"));
    assert_eq!(source.describe(), "path:wrappers/cpu");
    let serialized = project::manifest_to_rnx(&manifest);
    assert!(serialized.contains("rust: { path: \"wrappers/cpu\" }"), "{serialized}");
    let roundtrip = scratch::dir("rust-dep-path-roundtrip");
    std::fs::write(roundtrip.join("Project.config"), serialized).unwrap();
    let requests = graph::requests_from_config(manifest.project.as_ref().unwrap(), dir.path());
    assert_eq!(requests[0].root, dir.path().to_path_buf());
    let reparsed = project::load_manifest(&roundtrip).unwrap().unwrap();
    assert_eq!(reparsed.project.unwrap().dependencies, manifest.project.unwrap().dependencies);
}

#[test]
fn rust_path_source_rejects_absolute_and_escaping_paths() {
    let invalid = [
        "export default { project: { name: \"app\", version: \"0.1.0\" }, dependencies: { p: { rust: { path: \"/tmp/crate\" } } } }",
        "export default { project: { name: \"app\", version: \"0.1.0\" }, dependencies: { p: { rust: { path: \"../crate\" } } } }",
        "export default { project: { name: \"app\", version: \"0.1.0\" }, dependencies: { p: { rust: { path: \"crate\", git: \"https://example.invalid/x\" } } } }",
    ];
    for src in invalid {
        let dir = scratch::dir("rust-dep-invalid");
        std::fs::write(dir.join("Project.config"), src).unwrap();
        assert!(project::ProjectConfig::load_from_dir(&dir).is_err(), "must reject: {src}");
    }
}

#[test]
fn requests_are_sorted_and_deduplicated() {
    let config = load(BASE);
    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    let names: Vec<&str> = requests.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["parley", "serde", "wgpu"]);
    let merged = graph::requests_from_configs(&[(std::path::Path::new("/tmp/pkg"), &config), (std::path::Path::new("/tmp/pkg"), &config)]);
    let merged_names: Vec<&str> = merged.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(merged_names, names);
}

#[test]
fn opaque_methods_parse_round_trip_and_reach_bridge_inputs() {
    let src = r#"export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: { vello_cpu: { rust: "0.4", opaquePaths: { BezPath: "crate::vello_cpu::kurbo::BezPath" } } }
}
"#;
    let mut config = load(src);
    let DependencySpec::Rust { opaque_methods, .. } = config.dependencies.get_mut("vello_cpu").unwrap() else {
        panic!("expected rust dependency");
    };
    opaque_methods.insert(
        "BezPath".to_string(),
        std::collections::BTreeMap::from([("closePath".to_string(), "fn(&mut self)".to_string())]),
    );
    let DependencySpec::Rust { opaque_methods, .. } = &config.dependencies["vello_cpu"] else {
        panic!("expected rust dependency");
    };
    assert_eq!(opaque_methods["BezPath"]["closePath"].as_str(), "fn(&mut self)");
    let manifest = Manifest { project: Some(std::sync::Arc::new(config.clone())), workspace: None };
    let text = project::manifest_to_rnx(&manifest);
    assert!(text.contains("opaqueMethods: { BezPath: { closePath:"), "{text}");
    let dir = scratch::dir("rust-dep-opaque-methods-roundtrip");
    std::fs::write(dir.join("Project.config"), &text).unwrap();
    let again = project::ProjectConfig::load_from_dir(&dir).unwrap().unwrap();
    assert_eq!(again.dependencies, config.dependencies.clone());

    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    let descriptor = requests[0].descriptor();
    assert!(descriptor.contains(":method[BezPath.closePath]=fn(&mut self)"), "{descriptor}");
    let inputs = frontend::rustdep::bridge::BridgeInputs {
        requests,
        rustc_version: "1.100.1".to_string(),
        llvm_version: "23.1".to_string(),
        host: "x86_64-unknown-linux-gnu".to_string(),
        profile: frontend::rustdep::bridge::BridgeProfile::Dev,
        lto: frontend::rustdep::bridge::LtoMode::Off,
        used_symbols: Vec::new(),
        native_trace: false,
        jobs: 0,
    };
    assert_eq!(
        inputs.opaque_methods_by_module()["vello_cpu"]["BezPath"]["closePath"],
        "fn(&mut self)"
    );
    let paths = inputs.opaque_paths_by_module();
    assert_eq!(paths["vello_cpu"]["BezPath"], "crate::vello_cpu::kurbo::BezPath");
    assert!(!paths["vello_cpu"].contains_key("@opaqueConstructors"));
    assert!(!paths["vello_cpu"].contains_key("@opaqueMethods"));
}

#[test]
fn opaque_methods_change_the_request_descriptor() {
    let src = r#"export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: { vello_cpu: { rust: "0.4", opaquePaths: { BezPath: "crate::vello_cpu::kurbo::BezPath" }, opaqueMethods: { BezPath: { closePath: "fn(&mut self)" } } } }
}
"#;
    let config = load(src);
    let requests = graph::requests_from_config(&config, std::path::Path::new("/tmp/pkg"));
    let before = requests[0].descriptor();
    let mut changed = config.clone();
    let DependencySpec::Rust { opaque_methods, .. } = changed.dependencies.get_mut("vello_cpu").unwrap() else {
        panic!("expected rust dependency");
    };
    opaque_methods
        .get_mut("BezPath")
        .unwrap()
        .insert("closePath".to_string(), "fn(&self)".to_string());
    let altered = graph::requests_from_config(&changed, std::path::Path::new("/tmp/pkg"));
    assert_ne!(before, altered[0].descriptor());
}

#[test]
fn opaque_methods_reject_invalid_declarations() {
    let cases = [
        ("opaqueMethods: []", "`opaqueMethods` must be an object"),
        ("opaqueMethods: { BezPath: [] }", "opaqueMethods.BezPath"),
        ("opaqueMethods: { BezPath: {} }", "needs at least one method"),
        ("opaqueMethods: { BezPath: { closePath: 1 } }", "opaqueMethods.BezPath.closePath"),
        ("opaqueMethods: { BezPath: { closePath: \"fn(self: i64)\" } }", "by-value receivers"),
        ("opaqueMethods: { BezPath: { closePath: \"fn(&mut self, x: f32)\" } }", "unsupported parameter type `f32`"),
        ("opaqueMethods: { BezPath: { closePath: \"fn(&mut self) -> Vec<u8>\" } }", "unsupported result type"),
        ("opaqueMethods: { BezPath: { closePath: \"fn(&mut self) -> Option<Vec<u8>>\" } }", "unsupported optional result type"),
        ("opaqueMethods: { BezPath: { closePath: \"fn(x: f64, &self)\" } }", "first parameter"),
        ("opaqueConstructors: { Color: { fromRgba8: \"fn(r: i32, g: u8, b: u8, a: u8) -> Self\" } }", "unsupported parameter type `i32`"),
    ];
    let valid_constructor = "fn(r: u8, g: u8, b: u8, a: u8) -> Self";
    let src = format!(
        "export default {{ project: {{ name: \"app\", version: \"0.1.0\" }}, dependencies: {{ dep: {{ rust: \"1\", opaqueConstructors: {{ Color: {{ fromRgba8: \"{valid_constructor}\" }} }} }} }} }}\n"
    );
    let config = load(&src);
    let DependencySpec::Rust { opaque_constructors, .. } = &config.dependencies["dep"] else {
        panic!("expected rust dependency");
    };
    assert_eq!(opaque_constructors["Color"]["fromRgba8"].as_str(), valid_constructor);
    for (decl, expected) in cases {
        let src = format!(
            "export default {{ project: {{ name: \"app\", version: \"0.1.0\" }}, dependencies: {{ dep: {{ rust: \"1\", {decl} }} }} }}\n"
        );
        let dir = scratch::dir("rust-dep-bad-methods");
        std::fs::write(dir.join("Project.config"), &src).unwrap();
        let error = project::ProjectConfig::load_from_dir(&dir).unwrap_err();
        assert!(
            error.message.contains(expected),
            "{decl}: expected `{expected}`, got {}",
            error.message
        );
    }
}

#[test]
fn rustdoc_reexported_type_uses_public_definition_path() {
    let json = r#"{
      "root": "0:1",
      "index": {
        "0:1": {"id":"0:1","crate_id":0,"name":"dep","visibility":"public","kind":{"module":null},"attrs":[],"docs":"","inner":{"module":{"items":["0:2"]}}},
        "0:2": {"id":"0:2","crate_id":0,"name":null,"visibility":"public","kind":{"use":null},"attrs":[],"docs":"","inner":{"use":{"source":"api","name":"api","id":"0:3","is_glob":true}}},
        "0:3": {"id":"0:3","crate_id":0,"name":"api","visibility":"crate","kind":{"module":null},"attrs":[],"docs":"","inner":{"module":{"items":["0:4"]}}},
        "0:4": {"id":"0:4","crate_id":0,"name":"Adapter","visibility":"public","kind":{"struct":null},"attrs":[],"docs":"","span":{"filename":"/registry/src/dep-1/src/api/adapter.rs"},"inner":{"struct":{"kind":{"plain":{"fields":[],"has_stripped_fields":true}},"generics":{"params":[]}}}}
      }
    }"#;
    let items = frontend::rustdep::docs::parse_rustdoc_json(json).unwrap();
    let adapter = items.iter().find(|item| item.name == "Adapter").unwrap();
    assert_eq!(adapter.rust_def_path, vec!["Adapter".to_string()]);
    assert!(adapter.path.is_empty());
}

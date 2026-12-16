use crate::scratch;

use diagnostics::Code;
use frontend::ast::{Decl, Expr, FnBody, MapEntry, Stmt};
use frontend::modules::ModuleGraph;

fn tree(tag: &str, files: &[(&str, &str)]) -> crate::scratch::Scratch {
    let dir = crate::scratch::dir(&format!("data-{tag}"));
    for (name, src) in files {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, src).unwrap();
    }
    dir
}

fn const_value<'a>(module: &'a frontend::ast::Module, name: &str) -> &'a Expr {
    let holder = format!("__rnx_data_{name}");
    for decl in module.decls.iter() {
        if let Decl::Fn(d) = &decl.node
            && &*d.name == holder.as_str()
            && let FnBody::Block(block) = &d.body
            && let Some(stmt) = block.stmts.first()
            && let Stmt::Var { value, .. } = &stmt.node
        {
            return &value.node;
        }
    }
    panic!("data holder for `{name}` not found in {module:?}");
}

fn entry_module(dir: &std::path::Path) -> frontend::ast::Module {
    let graph = ModuleGraph::build(&dir.join("main.rnx")).unwrap_or_else(|e| panic!("{e}"));
    for f in &graph.files {
        if f.path == dir.join("main.rnx") {
            return (*f.module).clone();
        }
    }
    panic!("entry file not in graph");
}

fn map_entries<'a>(expr: &'a Expr) -> Vec<(&'a str, &'a Expr)> {
    match expr {
        Expr::MapLiteral(entries) => entries
            .iter()
            .filter_map(|e| match e {
                MapEntry::Field(k, v) => Some((&**k, &v.node)),
                MapEntry::Spread(_) => None,
            })
            .collect(),
        other => panic!("expected map literal, got {other:?}"),
    }
}

fn entry<'a>(expr: &'a Expr, key: &str) -> &'a Expr {
    map_entries(expr)
        .into_iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("key `{key}` not in map"))
}

#[test]
fn json_import_binds_value_with_std_json_rules() {
    let dir = tree(
        "json-rules",
        &[
            (
                "main.rnx",
                "import settings from json \"./settings.json\"\nfn Main(): Int { return 0; }\n",
            ),
            (
                "settings.json",
                "{\"name\": \"rasmalai\", \"port\": 8080, \"ratio\": 1.5, \"exp\": 1e2, \
                 \"big\": 9223372036854775807, \"too_big\": 9223372036854775808, \
                 \"dup\": 1, \"dup\": 2, \"flag\": true, \"nil\": null, \
                 \"tags\": [\"a\", \"b\"], \"nested\": {\"x\": 1}}\n",
            ),
        ],
    );
    let module = entry_module(&dir);
    let settings = const_value(&module, "settings");
    let keys: Vec<&str> = map_entries(settings).into_iter().map(|(k, _)| k).collect();
    assert_eq!(
        keys,
        vec!["big", "dup", "exp", "flag", "name", "nested", "nil", "port", "ratio", "tags", "too_big"],
        "serde_json's default map is byte-sorted like @std/json keys"
    );
    assert!(matches!(entry(settings, "big"), Expr::Int(9223372036854775807)));
    assert!(matches!(entry(settings, "too_big"), Expr::Float(f) if *f == 9223372036854775808.0_f64));
    assert!(matches!(entry(settings, "dup"), Expr::Int(2)), "repeated key keeps its last value");
    assert!(matches!(entry(settings, "exp"), Expr::Float(f) if *f == 100.0));
    assert!(matches!(entry(settings, "ratio"), Expr::Float(f) if *f == 1.5));
    assert!(matches!(entry(settings, "port"), Expr::Int(8080)));
    assert!(matches!(entry(settings, "flag"), Expr::Bool(true)));
    assert!(matches!(entry(settings, "nil"), Expr::Null));
    assert!(matches!(entry(settings, "name"), Expr::Interp(_)));
    match entry(settings, "tags") {
        Expr::Array(items) => assert_eq!(items.len(), 2),
        other => panic!("tags: {other:?}"),
    }
    assert!(matches!(entry(entry(settings, "nested"), "x"), Expr::Int(1)));
    let has_map_import = module.decls.iter().any(|d| {
        matches!(&d.node, Decl::Import(d) if matches!(&d.source, frontend::ast::ImportSource::Module(s) if s == "@std/collections"))
    });
    assert!(has_map_import, "object data needs the Map class: {module:?}");
}

#[test]
fn toml_import_binds_tables_and_datetimes_as_strings() {
    let dir = tree(
        "toml-rules",
        &[
            (
                "main.rnx",
                "import cfg from toml \"./cfg.toml\"\nfn Main(): Int { return 0; }\n",
            ),
            (
                "cfg.toml",
                "title = \"demo\"\ncount = 3\npi = 3.5\nflag = true\nwhen = 1979-05-27T07:32:00Z\n\
                 days = [\"mon\", \"tue\"]\n[owner]\nname = \"toml\"\n",
            ),
        ],
    );
    let module = entry_module(&dir);
    let cfg = const_value(&module, "cfg");
    assert!(matches!(entry(cfg, "count"), Expr::Int(3)));
    assert!(matches!(entry(cfg, "pi"), Expr::Float(f) if *f == 3.5));
    assert!(matches!(entry(cfg, "flag"), Expr::Bool(true)));
    match entry(cfg, "when") {
        Expr::Interp(parts) => {
            let text = format!("{parts:?}");
            assert!(text.contains("1979-05-27T07:32:00Z"), "{text}");
        }
        other => panic!("when: {other:?}"),
    }
    assert!(matches!(entry(entry(cfg, "owner"), "name"), Expr::Interp(_)));
    match entry(cfg, "days") {
        Expr::Array(items) => assert_eq!(items.len(), 2),
        other => panic!("days: {other:?}"),
    }
}

#[test]
fn json_import_rejects_deep_nesting() {
    let nested = format!("{}{}", "[".repeat(65), "]".repeat(65));
    let dir = tree(
        "json-depth",
        &[
            ("main.rnx", "import data from json \"./data.json\"\nfn Main(): Int { return 0; }\n"),
            ("data.json", &nested),
        ],
    );
    let err = ModuleGraph::build(&dir.join("main.rnx")).err().expect("depth 65 must fail");
    assert_eq!(err.code, Code::E108);
    assert!(err.message.contains("64"), "{}", err.message);
    assert!(err.span.is_some(), "{err:?}");
}

#[test]
fn json_import_reports_parse_position() {
    let dir = tree(
        "json-bad",
        &[
            ("main.rnx", "import data from json \"./data.json\"\nfn Main(): Int { return 0; }\n"),
            ("data.json", "{\"a\": }\n"),
        ],
    );
    let err = ModuleGraph::build(&dir.join("main.rnx")).err().expect("bad json must fail");
    assert_eq!(err.code, Code::E108);
    assert!(err.message.contains("line 1"), "{}", err.message);
}

#[test]
fn toml_import_reports_parse_error() {
    let dir = tree(
        "toml-bad",
        &[
            ("main.rnx", "import cfg from toml \"./cfg.toml\"\nfn Main(): Int { return 0; }\n"),
            ("cfg.toml", "key = \n"),
        ],
    );
    let err = ModuleGraph::build(&dir.join("main.rnx")).err().expect("bad toml must fail");
    assert_eq!(err.code, Code::E108);
    assert!(err.message.contains("invalid TOML"), "{}", err.message);
}

#[test]
fn data_import_missing_absolute_and_escape_paths_rejected() {
    let missing = tree(
        "data-missing",
        &[("main.rnx", "import data from json \"./nope.json\"\nfn Main(): Int { return 0; }\n")],
    );
    let err = ModuleGraph::build(&missing.join("main.rnx")).err().expect("missing must fail");
    assert_eq!(err.code, Code::E108);
    assert!(err.message.contains("cannot read"), "{}", err.message);

    let absolute = tree(
        "data-absolute",
        &[("main.rnx", "import data from json \"/etc/hostname\"\nfn Main(): Int { return 0; }\n")],
    );
    let err = ModuleGraph::build(&absolute.join("main.rnx")).err().expect("absolute must fail");
    assert_eq!(err.code, Code::E108);
    assert!(err.message.contains("must be relative"), "{}", err.message);

    let dir = crate::scratch::dir("data-escape");
    std::fs::create_dir_all(dir.join("proj")).unwrap();
    std::fs::write(dir.join("outside.json"), "{\"x\": 1}\n").unwrap();
    std::fs::write(
        dir.join("proj/main.rnx"),
        "import data from json \"../outside.json\"\nfn Main(): Int { return 0; }\n",
    )
    .unwrap();
    let err = ModuleGraph::build(&dir.join("proj/main.rnx")).err().expect("escape must fail");
    assert_eq!(err.code, Code::E108);
    assert!(err.message.contains("escapes"), "{}", err.message);
}

#[test]
fn data_import_rejects_oversize_file() {
    let big = format!("\"{}\"\n", "a".repeat(1024 * 1024));
    let dir = tree(
        "data-oversize",
        &[
            ("main.rnx", "import data from json \"./data.json\"\nfn Main(): Int { return 0; }\n"),
            ("data.json", &big),
        ],
    );
    let err = ModuleGraph::build(&dir.join("main.rnx")).err().expect("oversize must fail");
    assert_eq!(err.code, Code::E108);
    assert!(err.message.contains("byte limit"), "{}", err.message);
}

#[test]
fn data_import_edit_is_seen_on_rebuild_without_rnx_change() {
    let dir = tree(
        "data-edit",
        &[
            ("main.rnx", "import settings from json \"./settings.json\"\nfn Main(): Int { return 0; }\n"),
            ("settings.json", "{\"port\": 1}\n"),
        ],
    );
    let first = entry_module(&dir);
    assert!(matches!(entry(const_value(&first, "settings"), "port"), Expr::Int(1)));
    std::fs::write(dir.join("settings.json"), "{\"port\": 2}\n").unwrap();
    let second = entry_module(&dir);
    assert!(matches!(entry(const_value(&second, "settings"), "port"), Expr::Int(2)));
}

#[test]
fn data_import_stays_forbidden_in_project_config() {
    let err = frontend::config::parse_with(
        "import settings from json \"./settings.json\"\nexport default {}\n",
        frontend::config::ConfigTarget::host(),
    )
    .err().expect("config eval must reject data imports");
    assert!(err.contains("not permitted"), "{err}");
}

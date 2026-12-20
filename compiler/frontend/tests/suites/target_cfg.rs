use diagnostics::Code;
use frontend::ast as A;
use frontend::macros::{self, MacroOptions};
use frontend::modules::ModuleGraph;
use frontend::parser::Parser;

fn pin_host_target() {
    if let Ok(host) = sysroot::target::Target::host() {
        sysroot::target::set_active_target(host);
    }
}

fn parse(src: &str) -> A::Module {
    Parser::parse_module(src).unwrap_or_else(|e| panic!("{e}"))
}

fn expand_all(src: &str, base: &std::path::Path) -> (A::Module, Vec<diagnostics::Diagnostic>) {
    pin_host_target();
    let mut m = parse(src);
    let mut diags: Vec<diagnostics::Diagnostic> = m.warnings.to_vec();
    let mut opts = MacroOptions::new(base.to_path_buf());
    diags.extend(macros::expand_syntax(&mut m, &mut opts));
    diags.extend(macros::expand_comptime(&mut m, &mut opts, None));
    let facts = macros::TargetFacts::current();
    diags.extend(macros::strip_target(&mut m, &facts));
    (m, diags)
}

fn check_all(src: &str, base: &std::path::Path) -> Vec<diagnostics::Diagnostic> {
    let (mut m, mut diags) = expand_all(src, base);
    diags.extend(frontend::desugar::desugar(&mut m));
    diags.extend(frontend::semantic::check(&m));
    diags
}

fn check_here(src: &str) -> Vec<diagnostics::Diagnostic> {
    let dir = crate::scratch::dir("fe-target-cfg");
    check_all(src, &dir)
}

fn errors(diags: &[diagnostics::Diagnostic]) -> Vec<&diagnostics::Diagnostic> {
    diags.iter().filter(|d| !d.code.is_warning()).collect()
}

fn has_code(diags: &[diagnostics::Diagnostic], code: &str) -> bool {
    diags.iter().any(|d| d.code.as_str() == code)
}

#[test]
fn target_cfg_strip_dead_aarch64_branch_on_x86_64() {
    let src = "fn Main(): Int {\n    if Target.isAarch64 {\n        return Nope.nope() + undefinedFn();\n    }\n    return 0;\n}\n";
    let diags = check_here(src);
    let errs = errors(&diags);
    assert!(errs.is_empty(), "{diags:?}");
}

#[test]
fn target_cfg_live_x86_64_branch_errors() {
    let src = "fn Main(): Int {\n    if Target.isX86_64 {\n        return Nope.nope() + undefinedFn();\n    }\n    return 0;\n}\n";
    let diags = check_here(src);
    let errs = errors(&diags);
    assert!(!errs.is_empty(), "{diags:?}");
}

#[test]
fn target_cfg_item_level_dead_call_is_clean() {
    let src = "#[Target(.isAarch64)]\nfn armOnly(): Int {\n    return 1;\n}\n\nfn Main(): Int {\n    if Target.isAarch64 {\n        return armOnly();\n    }\n    return 0;\n}\n";
    let diags = check_here(src);
    let errs = errors(&diags);
    assert!(errs.is_empty(), "{diags:?}");
}

#[test]
fn target_cfg_item_level_live_call_errors() {
    let src = "#[Target(.isAarch64)]\nfn armOnly(): Int {\n    return 1;\n}\n\nfn Main(): Int {\n    return armOnly();\n}\n";
    let diags = check_here(src);
    let errs = errors(&diags);
    assert!(!errs.is_empty(), "{diags:?}");
}

#[test]
fn target_cfg_switch_prunes_aarch64_arm() {
    let src = "fn Main(): Int {\n    switch Target.arch {\n    case .Aarch64: return Undefined.call() + undefinedFn();\n    default: return 0;\n    }\n}\n";
    let diags = check_here(src);
    let errs = errors(&diags);
    assert!(errs.is_empty(), "{diags:?}");
}

#[test]
fn target_cfg_pointer_bits_fact_rewritten() {
    let src = "fn Main(): Int {\n    println!(Target.pointerBits);\n    return 0;\n}\n";
    let diags = check_here(src);
    let errs = errors(&diags);
    assert!(errs.is_empty(), "{diags:?}");
}

#[test]
fn target_cfg_nonconstant_predicate_is_e123() {
    let src = "#[Target(someUnknown)]\nfn f(): Int {\n    return 1;\n}\n\nfn Main(): Int {\n    return f();\n}\n";
    let diags = check_here(src);
    assert!(has_code(&diags, "E123"), "{diags:?}");
}

#[test]
fn deprecated_warns_w207_with_message() {
    let src = "#[Deprecated(\"use x instead\")]\nfn old(): Int {\n    return 1;\n}\n\nfn Main(): Int {\n    return old();\n}\n";
    let diags = check_here(src);
    let hit = diags
        .iter()
        .find(|d| d.code.as_str() == "W207" && d.message.contains("use x instead"));
    assert!(hit.is_some(), "{diags:?}");
}

#[test]
fn must_use_discarded_warns_w208() {
    let src = "#[MustUse]\nfn compute(): Int {\n    return 1;\n}\n\nfn Main(): Int {\n    compute();\n    return 0;\n}\n";
    let diags = check_here(src);
    assert!(has_code(&diags, "W208"), "{diags:?}");
}

#[test]
fn must_use_assigned_no_w208() {
    let src = "#[MustUse]\nfn compute(): Int {\n    return 1;\n}\n\nfn Main(): Int {\n    let v = compute();\n    return v;\n}\n";
    let diags = check_here(src);
    assert!(!has_code(&diags, "W208"), "{diags:?}");
}

#[test]
fn embed_string_expands_file_content() {
    let dir = crate::scratch::dir("fe-embed-string");
    std::fs::write(dir.join("note.txt"), "hello rasmalai").unwrap();
    let src =
        "fn Main(): Int {\n    let s = EmbedString!(\"note.txt\");\n    return s.length();\n}\n";
    let (m, expand_diags) = expand_all(src, &dir);
    assert!(errors(&expand_diags).is_empty(), "{expand_diags:?}");
    let text = format!("{m:?}");
    assert!(!text.contains("Macro { name: \"EmbedString\""), "{text}");
    assert!(text.contains("hello rasmalai"), "{text}");
    let diags = check_all(src, &dir);
    let errs = errors(&diags);
    assert!(errs.is_empty(), "{diags:?}");
}

#[test]
fn embed_string_invalid_utf8_is_e122() {
    let dir = crate::scratch::dir("fe-embed-string-bad");
    std::fs::write(dir.join("bad.txt"), [0xffu8, 0xfe, 0x41]).unwrap();
    let src =
        "fn Main(): Int {\n    let s = EmbedString!(\"bad.txt\");\n    return s.length();\n}\n";
    let (_m, diags) = expand_all(src, &dir);
    assert!(diags.iter().any(|d| d.code == Code::E122), "{diags:?}");
}

#[test]
fn cpu_has_known_feature_typechecks() {
    pin_host_target();
    let dir = crate::scratch::dir("fe-cpu-has");
    std::fs::write(
        dir.join("main.rnx"),
        "fn Main(): Int {\n    if CPU.has(\"avx2\") {\n        return 1;\n    }\n    return 0;\n}\n",
    )
    .unwrap();
    let g = ModuleGraph::build(&dir.join("main.rnx")).unwrap();
    let m = g.resolve().unwrap();
    let diags = frontend::semantic::check(&m);
    let errs = errors(&diags);
    assert!(errs.is_empty(), "{diags:?}");
}

#[test]
fn cpu_has_unknown_feature_is_e108() {
    pin_host_target();
    let dir = crate::scratch::dir("fe-cpu-has-bogus");
    std::fs::write(
        dir.join("main.rnx"),
        "fn Main(): Int {\n    if CPU.has(\"bogus\") {\n        return 1;\n    }\n    return 0;\n}\n",
    )
    .unwrap();
    let g = ModuleGraph::build(&dir.join("main.rnx")).unwrap();
    let m = g.resolve().unwrap();
    let diags = frontend::semantic::check(&m);
    assert!(
        diags.iter().any(|d| d.code == Code::E108),
        "{diags:?}"
    );
}

#[test]
fn cpu_feature_table_indices_are_sequential() {
    for (i, (name, idx)) in frontend::runtime::CPU_FEATURES.iter().enumerate() {
        assert_eq!(*idx, i as i64, "feature {name}");
    }
    assert_eq!(frontend::runtime::cpu_feature_index("avx2"), Some(18));
    assert_eq!(frontend::runtime::cpu_feature_index("bogus"), None);
}

#[test]
fn target_cfg_cpu_has_typechecks() {
    pin_host_target();
    let dir = crate::scratch::dir("fe-cpu-has");
    std::fs::write(
        dir.join("main.rnx"),
        "fn Main(): Int {\n    return CPU.has(\"avx2\") ? 1 : 0;\n}\n",
    )
    .unwrap();
    let g = ModuleGraph::build(&dir.join("main.rnx")).unwrap();
    let m = g.resolve().unwrap();
    let diags = frontend::semantic::check(&m);
    let errs = errors(&diags);
    assert!(errs.is_empty(), "{diags:?}");
}

#[test]
fn target_cfg_cpu_tier_is_unknown_static() {
    let diags = check_here("fn Main(): Int {\n    return CPU.tier();\n}\n");
    let errs = errors(&diags);
    assert!(!errs.is_empty(), "CPU.tier must be rejected: {diags:?}");
    assert!(
        diags.iter().any(|d| d.message.contains("unknown static `CPU.tier`")),
        "{diags:?}"
    );
}

use crate::ast::*;
use diagnostics::{decl_file, tag_new, Code, DeclFiles, Diagnostic, Span};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

mod lints;
mod walker;

use self::lints::{check_cyclic_defaults, check_w104, check_w108, check_w109};

pub fn check(module: &Module) -> Vec<Diagnostic> {
    check_with_files(module, &DeclFiles::new())
}

pub fn check_with_files(module: &Module, files: &DeclFiles) -> Vec<Diagnostic> {
    check_with_files_and_surface(module, files, None)
}

pub fn check_with_files_and_surface(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
) -> Vec<Diagnostic> {
    check_with_files_surface_misuse(module, files, cabi_surface, false)
}

pub fn check_with_files_and_surface_cached(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    taint: &mut crate::unsafe_taint::TaintCache,
    scope: &mut ScopeCache,
    changed: Option<&std::collections::BTreeSet<String>>,
) -> Vec<Diagnostic> {
    check_with_files_surface_misuse_inner(
        module,
        files,
        cabi_surface,
        false,
        Some((taint, changed)),
        Some((scope, changed)),
    )
}

pub fn check_with_files_surface_misuse(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    surface_misuse: bool,
) -> Vec<Diagnostic> {
    check_with_files_surface_misuse_inner(module, files, cabi_surface, surface_misuse, None, None)
}

fn check_with_files_surface_misuse_inner(
    module: &Module,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    surface_misuse: bool,
    mut taint: Option<(
        &mut crate::unsafe_taint::TaintCache,
        Option<&std::collections::BTreeSet<String>>,
    )>,
    mut scope: Option<(&mut ScopeCache, Option<&std::collections::BTreeSet<String>>)>,
) -> Vec<Diagnostic> {
    let trace = std::env::var_os("RNX_DEV_TRACE").is_some();
    let mut step = trace.then(std::time::Instant::now);
    let mut diags = Vec::new();
    for decl in &module.decls {
        if let Decl::Class { name, members, .. } = &decl.node {
            let from = diags.len();
            check_w104(name, members, &mut diags);
            check_w109(name, members, &mut diags);
            tag_new(&mut diags, from, decl_file(files, decl.span));
        }
    }
    crate::modules::trace_step(&mut step, "sem w104/w109");
    check_w108(module, &mut diags, files);
    check_cyclic_defaults(module, &mut diags, files);
    crate::modules::trace_step(&mut step, "sem cyclic");
    check_scopes(module, &mut diags, files, scope.take());
    crate::modules::trace_step(&mut step, "sem scopes");
    check_export_cabi(module, &mut diags, files, cabi_surface, surface_misuse);
    crate::modules::trace_step(&mut step, "sem cabi");
    let taint_from = diags.len();
    match taint.take() {
        Some((cache, changed)) => diags.extend(crate::unsafe_taint::check_module_cached(
            module, cache, changed,
        )),
        None => diags.extend(crate::unsafe_taint::check_module(module)),
    }
    crate::modules::trace_step(&mut step, "sem taint");
    for d in &mut diags[taint_from..] {
        if d.file.is_none()
            && let Some(span) = d.span
            && let Some(path) = decl_file(files, span) {
                d.file = Some(path);
            }
    }
    diags.sort_by(|a, b| {
        a.code
            .as_str()
            .cmp(b.code.as_str())
            .then(a.message.cmp(&b.message))
    });
    diags
}
pub(crate) const SCOPE_BUILTINS: &[&str] = &[
    "assert",
    "typeOf",
    "Pointer",
    "Address",
    "__testCheck",
];

pub(crate) fn scope_builtin(name: &str) -> bool {
    if SCOPE_BUILTINS.contains(&name) {
        return true;
    }
    if matches!(name, "IO" | "Thread" | "ThreadPool") {
        return crate::modules::selected_prelude().is_none() || crate::prelude::provides(name);
    }
    false
}

fn starts_uppercase(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

fn canon_ty<'a>(name: &'a str) -> Cow<'a, str> {
    match crate::prelude::short_name(name) {
        "Char" => Cow::Borrowed("String"),
        short => Cow::Borrowed(short),
    }
}

const REMOVED_TYPES: &[(&str, &str)] = &[("Str", "String"), ("Poll", "Promise")];

fn is_removed_poll_base(e: &Expr) -> bool {
    matches!(e, Expr::Ident(n) if n == "Poll")
}

fn generic_args(ty: &str) -> Option<Vec<String>> {
    let start = ty.find('<')?;
    let end = ty.rfind('>')?;
    if end <= start + 1 {
        return None;
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in ty[start + 1..end].chars() {
        match c {
            '<' => {
                depth += 1;
                current.push(c);
            }
            '>' => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            ',' if depth == 0 => {
                out.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    out.push(current.trim().to_string());
    if out.iter().any(String::is_empty) {
        return None;
    }
    Some(out)
}

pub(crate) fn array_element(ty: &str) -> Option<String> {
    if crate::prelude::short_name(ty) != "Array" {
        return None;
    }
    generic_args(ty)?.into_iter().next()
}


fn result_payload(ty: &str) -> Option<String> {
    if crate::prelude::short_name(ty) != "Result" {
        return None;
    }
    generic_args(ty)?.into_iter().next()
}

fn builtin_method_sig(base_ty: &str, method: &str) -> Option<(usize, Vec<String>, Option<String>)> {
    let base = crate::prelude::short_name(base_ty);
    let sig = match (base, method) {
        ("String", "length") => (0, Vec::new(), Some("Int".into())),
        ("String", "len") => (0, Vec::new(), Some("Int".into())),
        ("String", "slice") => (2, vec!["Int".into(), "Int".into()], Some("String".into())),
        ("String", "indexOf") => (1, vec!["String".into()], Some("Int".into())),
        ("String", "trim") => (0, Vec::new(), Some("String".into())),
        ("String", "concat") => (1, vec!["String".into()], Some("String".into())),
        ("String", "charCodeAt") => (1, vec!["Int".into()], Some("Int".into())),
        ("Int", "toString") => (0, Vec::new(), Some("String".into())),
        ("Float", "toString") => (0, Vec::new(), Some("String".into())),
        ("Float", "toBits") => (0, Vec::new(), Some("Int".into())),
        ("Float", "asFast") => (0, Vec::new(), Some("FastFloat".into())),
        ("Float", "asStrict") => (0, Vec::new(), Some("Float".into())),
        ("Bool", "toString") => (0, Vec::new(), Some("String".into())),
        ("Array", "length") => (0, Vec::new(), Some("Int".into())),
        ("Array", "len") => (0, Vec::new(), Some("Int".into())),
        ("Array", "isEmpty") => (0, Vec::new(), Some("Bool".into())),
        ("Array", "push") => (1, Vec::new(), None),
        ("Array", "pop") => (0, Vec::new(), None),
        ("Result", "isOk") => (0, Vec::new(), Some("Bool".into())),
        ("Result", "isErr") => (0, Vec::new(), Some("Bool".into())),
        ("Result", "unwrap") => (0, Vec::new(), result_payload(base_ty)),
        ("Result", "unwrapOr") => match result_payload(base_ty) {
            Some(payload) => (1, vec![payload.clone()], Some(payload)),
            None => (1, Vec::new(), None),
        },
        _ => return None,
    };
    Some(sig)
}

fn is_higher_order(base: &str, method: &str) -> bool {
    (base == "Array" || base == "Result") && method == "map"
        || (base == "Array" && method == "filter")
}

fn removed_replacement(name: &str) -> Option<&'static str> {
    REMOVED_TYPES.iter().find(|(old, _)| *old == name).map(|(_, new)| *new)
}

fn ty_name(t: &Type) -> Option<String> {
    if t.fn_sig.is_some() {
        return None;
    }
    if !t.tuple.is_empty() {
        return None;
    }
    let base = t.path.last().cloned()?;
    let short = crate::prelude::short_name(&base).to_string();
    if t.args.is_empty() {
        return Some(short);
    }
    let mut inner = Vec::with_capacity(t.args.len());
    for a in &t.args {
        inner.push(ty_name(a)?);
    }
    Some(format!("{short}<{}>", inner.join(", ")))
}

fn array_elem(t: &Type) -> Option<String> {
    let last = t.path.last()?;
    if crate::prelude::short_name(last) != "Array" {
        return None;
    }
    t.args.first().and_then(ty_name)
}

fn promise_inner(ty: &str) -> Option<String> {
    if crate::prelude::short_name(ty) != "Promise" {
        return None;
    }
    let start = ty.find('<')?;
    let end = ty.rfind('>')?;
    if end <= start + 1 {
        return None;
    }
    let inner = ty[start + 1..end].trim();
    if inner.is_empty() {
        return None;
    }
    Some(inner.to_string())
}

struct VarInfo {
    ty: Option<String>,
    elem: Option<String>,
    mutable: bool,
}

struct ScopeCheck<'a> {
    module: &'a Module,
    globals: BTreeSet<String>,
    consts: BTreeSet<String>,
    let_names: BTreeSet<String>,
    classes: BTreeSet<String>,
    methods: BTreeMap<String, BTreeMap<String, (usize, usize)>>,
    statics: BTreeMap<String, BTreeSet<String>>,
    fields: BTreeMap<String, BTreeSet<String>>,
    field_types: BTreeMap<String, BTreeMap<String, String>>,
    current_class: Option<String>,
    known_types: BTreeSet<String>,
    fn_rets: BTreeMap<String, Option<String>>,
    runtime_any: BTreeSet<String>,
    fn_arity: BTreeMap<String, (usize, usize)>,
    ctors: BTreeMap<String, (usize, usize)>,
    fn_params: BTreeMap<String, Vec<(String, Option<String>)>>,
    method_params: BTreeMap<String, BTreeMap<String, Vec<(String, Option<String>)>>>,
    ctor_params: BTreeMap<String, Vec<(String, Option<String>)>>,
    ext_params: BTreeMap<String, BTreeMap<String, Vec<(String, Option<String>)>>>,
    extensions: BTreeMap<String, BTreeMap<String, (usize, usize)>>,
    conforms: BTreeMap<String, Vec<String>>,
    variants: BTreeMap<String, String>,
    async_fns: BTreeSet<String>,
    async_methods: BTreeMap<String, BTreeSet<String>>,
    scopes: Vec<BTreeMap<String, VarInfo>>,
    used_prelude: BTreeSet<String>,
    allow_this: bool,
    expected: Option<String>,
    enum_hint: Option<String>,
    stmt_span: Span,
    diags: Vec<Diagnostic>,
}
fn check_returns_for_fn(
    checker: &mut ScopeCheck,
    params: &[Param],
    ret: &Option<Type>,
    body: &FnBody,
    allow_this: bool,
    is_async: bool,
    sig_span: Span,
) {
    checker.walk_fn_body(params, ret, body, allow_this, is_async, sig_span);
}

fn let_names_decl(decl: &Decl, out: &mut BTreeSet<String>) {
    match decl {
        Decl::Fn(f) => let_names_body(&f.body, out),
        Decl::Class { members, .. } | Decl::Struct { members, .. } => {
            for m in members {
                match &m.node {
                    ClassMember::Method(f) => let_names_body(&f.body, out),
                    ClassMember::Init { body: b, .. } => let_names_block(b, out),
                    ClassMember::Deinit(b) => let_names_block(b, out),
                    ClassMember::OnReload { body: b, .. } => let_names_block(b, out),
                    _ => {}
                }
            }
        }
        Decl::Stmt(st) => let_names_stmt(&st.node, out),
        _ => {}
    }
}

fn let_names_block(b: &Block, out: &mut BTreeSet<String>) {
    for s in &b.stmts {
        let_names_stmt(&s.node, out);
    }
}
fn let_names_body(b: &FnBody, out: &mut BTreeSet<String>) {
    match b {
        FnBody::Block(b) => let_names_block(b, out),
        FnBody::Expr(_) => {}
    }
}
fn let_names_stmt(s: &Stmt, out: &mut BTreeSet<String>) {
    match s {
        Stmt::Var { name, .. } => {
            out.insert(name.clone());
        }
        Stmt::DestructureTuple { names, .. } => {
            for n in names {
                out.insert(n.clone());
            }
        }
        Stmt::DestructureArray { names, rest, .. } => {
            for n in names {
                out.insert(n.clone());
            }
            if let Some(r) = rest {
                out.insert(r.clone());
            }
        }
        Stmt::DestructureRecord { fields, rest, .. } => {
            for (_, local) in fields {
                out.insert(local.clone());
            }
            if let Some(r) = rest {
                out.insert(r.clone());
            }
        }
        Stmt::If { then, otherwise, .. } => {
            let_names_block(then, out);
            if let Some(e) = otherwise {
                match e {
                    Else::Block(b) => let_names_block(b, out),
                    Else::If(s) => let_names_stmt(&s.node, out),
                }
            }
        }
        Stmt::For { binding, body: b, .. } => {
            match binding {
                ForBinding::One(n) => {
                    out.insert(n.clone());
                }
                ForBinding::Many(ns) => {
                    for n in ns {
                        out.insert(n.clone());
                    }
                }
            }
            let_names_block(b, out);
        }
        Stmt::While { body: b, .. } | Stmt::DoWhile { body: b, .. } => let_names_block(b, out),
        Stmt::Switch { cases, default, .. } => {
            for c in cases {
                for s in &c.body {
                    let_names_stmt(&s.node, out);
                }
            }
            if let Some(d) = default {
                for s in d {
                    let_names_stmt(&s.node, out);
                }
            }
        }
        Stmt::Defer(b) | Stmt::UnsafeBlock(b) => let_names_block(b, out),
        Stmt::Guard { name, otherwise, .. } => {
            out.insert(name.clone());
            let_names_block(otherwise, out);
        }
        Stmt::Try { body: b, catch, finally, .. } => {
            let_names_block(b, out);
            if let Some((n, cb)) = catch {
                out.insert(n.clone());
                let_names_block(cb, out);
            }
            if let Some(f) = finally {
                let_names_block(f, out);
            }
        }
        _ => {}
    }
}
fn run_scope_check<'m>(module: &'m Module, files: &DeclFiles) -> ScopeCheck<'m> {
    run_scope_check_with(module, files, None)
}

fn run_scope_check_with<'m>(
    module: &'m Module,
    files: &DeclFiles,
    mut cache: Option<(&mut ScopeCache, Option<&BTreeSet<String>>)>,
) -> ScopeCheck<'m> {
    let mut globals = BTreeSet::new();
    let mut consts = BTreeSet::new();
    let mut classes = BTreeSet::new();
    let mut fn_rets: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut runtime_any: BTreeSet<String> = BTreeSet::new();
    let mut async_fns: BTreeSet<String> = BTreeSet::new();
    let mut async_methods: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut conforms: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut runtime_issues: Vec<Diagnostic> = Vec::new();
    let mut variants: BTreeMap<String, String> = BTreeMap::new();
    let mut links: Vec<(String, String)> = Vec::new();
    let mut fn_arity: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut fn_params: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
    let mut methods: BTreeMap<String, BTreeMap<String, (usize, usize)>> = BTreeMap::new();
    let mut statics: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut method_params: BTreeMap<String, BTreeMap<String, Vec<(String, Option<String>)>>> =
        BTreeMap::new();
    let mut fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut field_types: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut ctors: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut ctor_params: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
    let mut let_names: BTreeSet<String> = BTreeSet::new();
    let mut extensions: BTreeMap<String, BTreeMap<String, (usize, usize)>> = BTreeMap::new();
    let mut ext_params: BTreeMap<String, BTreeMap<String, Vec<(String, Option<String>)>>> =
        BTreeMap::new();
    for decl in &module.decls {
        match &decl.node {
            Decl::Fn(f) => {
                globals.insert(f.name.clone());
                fn_rets.insert(f.name.clone(), f.ret.as_ref().and_then(ty_name));
                fn_arity.insert(
                    f.name.clone(),
                    (
                        f.params.iter().filter(|p| p.default.is_none()).count(),
                        f.params.len(),
                    ),
                );
                fn_params.insert(
                    f.name.clone(),
                    f.params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                        .collect(),
                );
                if f.is_async {
                    async_fns.insert(f.name.clone());
                }
            }
            Decl::Class { name, extends, with, .. } => {
                globals.insert(name.clone());
                classes.insert(name.clone());
                let cshort = crate::prelude::short_name(name).to_string();
                for t in with {
                    if let Some(last) = t.path.last() {
                        let ishort =
                            last.rsplit('.').next().unwrap_or(last).to_string();
                        conforms.entry(cshort.clone()).or_default().push(ishort);
                    }
                }
                if let Some(p) = extends {
                    if let Some(last) = p.path.last() {
                        links.push((
                            cshort.clone(),
                            crate::prelude::short_name(last).to_string(),
                        ));
                    }
                }
                for t in with {
                    if let Some(last) = t.path.last() {
                        links.push((
                            cshort.clone(),
                            crate::prelude::short_name(last).to_string(),
                        ));
                    }
                }
            }
            Decl::Struct { name, .. } => {
                globals.insert(name.clone());
            }
            Decl::Enum { name, members, .. } => {
                globals.insert(name.clone());
                let eshort = crate::prelude::short_name(name).to_string();
                for m in members {
                    globals.insert(m.name.clone());
                    variants.insert(
                        crate::prelude::short_name(&m.name).to_string(),
                        eshort.clone(),
                    );
                }
            }
            Decl::Record { name, .. } => {
                globals.insert(name.clone());
            }
            Decl::Const { name, .. } => {
                globals.insert(name.clone());
                consts.insert(name.clone());
            }
            Decl::Import(d) => {
                match &d.clause {
                    ImportClause::Named(specs) | ImportClause::DefaultAndNamed(_, specs) => {
                        for spec in specs {
                            globals.insert(crate::modules::import_local_name(spec));
                            if let Some(sig) = &spec.native_fn {
                                let local = sig.alias.clone().unwrap_or_else(|| sig.name.clone());
                                fn_rets.insert(local, sig.ret.as_ref().and_then(ty_name));
                            }
                        }
                    }
                    _ => {}
                }
                match &d.clause {
                    ImportClause::Namespace(ns) | ImportClause::Default(ns) => {
                        globals.insert(ns.clone());
                    }
                    ImportClause::DefaultAndNamed(d, _) => {
                        globals.insert(d.clone());
                    }
                    _ => {}
                }
                if let ImportSource::Native(_) = &d.source {
                    for local in crate::modules::native_import_locals(&d.clause) {
                        globals.insert(local);
                    }
                }
                if let ImportSource::Runtime(module) = &d.source {
                    for local in crate::modules::runtime_import_locals(&d.clause) {
                        globals.insert(local);
                    }
                    match &d.clause {
                        ImportClause::Named(specs) => {
                            for spec in specs {
                                if let Some(sig) = &spec.native_fn {
                                    let local =
                                        sig.alias.clone().unwrap_or_else(|| sig.name.clone());
                                    fn_rets.insert(local.clone(), sig.ret.as_ref().and_then(ty_name));
                                    fn_arity.insert(
                                        local.clone(),
                                        (
                                            sig.params
                                                .iter()
                                                .filter(|p| p.default.is_none())
                                                .count(),
                                            sig.params.len(),
                                        ),
                                    );
                                    fn_params.insert(
                                        local.clone(),
                                        sig.params
                                            .iter()
                                            .map(|p| {
                                                (p.name.clone(), p.ty.as_ref().and_then(ty_name))
                                            })
                                            .collect(),
                                    );
                                    if crate::runtime::lookup(&sig.name)
                                        .is_some_and(|d| d.ret == "Any")
                                    {
                                        runtime_any.insert(local);
                                    }
                                    if let Some(diag) =
                                        crate::security::check_runtime_sig(module, sig, d.source_span)
                                    {
                                        runtime_issues.push(diag);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Decl::ExportFrom(d) => {
                if let ImportSource::Native(_) = &d.source
                    && let ExportClause::Native(sigs) = &d.clause
                {
                    for sig in sigs {
                        let local = sig.alias.clone().unwrap_or_else(|| sig.name.clone());
                        globals.insert(local.clone());
                        fn_rets.insert(local, sig.ret.as_ref().and_then(ty_name));
                    }
                }
                if let ImportSource::Runtime(module) = &d.source {
                    runtime_issues.push(
                        Diagnostic::new(
                            Code::E108,
                            "runtime functions cannot be re-exported; import them where they are used",
                        )
                        .with_span(d.source_span)
                        .with_hint(format!(
                            "use `import {{ fn name(params): Ret }} from runtime \"{module}\"`"
                        )),
                    );
                }
            }
            Decl::ExportList(specs) => {
                for spec in specs {
                    globals.insert(spec.alias.clone().unwrap_or_else(|| spec.name.clone()));
                }
            }
            Decl::ExportDefault(_) => {
                globals.insert("__default_export".to_string());
                consts.insert("__default_export".to_string());
            }
            _ => {}
        }
        match &decl.node {
            Decl::Class { name, members, .. }
            | Decl::Struct { name, members, .. }
            | Decl::Trait { name, members, .. }
            | Decl::Interface { name, members, .. } => {
        let cshort = crate::prelude::short_name(name).to_string();
        for m in members {
            match &m.node {
                ClassMember::Method(f) => {
                    let total = f.params.len();
                    let mandatory = f.params.iter().filter(|p| p.default.is_none()).count();
                    if f.is_static {
                        statics.entry(cshort.clone()).or_default().insert(f.name.clone());
                    }
                    methods
                        .entry(cshort.clone())
                        .or_default()
                        .insert(f.name.clone(), (mandatory, total));
                    method_params.entry(cshort.clone()).or_default().insert(
                        f.name.clone(),
                        f.params
                            .iter()
                            .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                            .collect(),
                    );
                    if f.is_async {
                        async_methods.entry(cshort.clone()).or_default().insert(f.name.clone());
                    }
                }
                ClassMember::Field(f) => {
                    fields.entry(cshort.clone()).or_default().insert(f.name.clone());
                    if let Some(t) = f.ty.as_ref().and_then(ty_name) {
                        field_types
                            .entry(cshort.clone())
                            .or_default()
                            .insert(f.name.clone(), t);
                    }
                }
                ClassMember::Init { params, .. } => {
                    let total = params.len();
                    let mandatory = params.iter().filter(|p| p.default.is_none()).count();
                    let tys: Vec<(String, Option<String>)> = params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                        .collect();
                    ctors.insert(name.clone(), (mandatory, total));
                    ctor_params.insert(name.clone(), tys.clone());
                    ctors.insert(cshort.clone(), (mandatory, total));
                    ctor_params.insert(cshort.clone(), tys);
                }
                _ => {}
            }
        }
            }
            _ => {}
        }
        match &decl.node {
            Decl::Extension { target, members, .. } => {
            let tname = target
                .path
                .last()
                .map(|s| s.rsplit('.').next().unwrap_or(s).to_string())
                .unwrap_or_default();
            for m in members {
                if let ClassMember::Method(f) = &m.node {
                    let total = f.params.len();
                    let mandatory = f.params.iter().filter(|p| p.default.is_none()).count();
                    extensions
                        .entry(tname.clone())
                        .or_default()
                        .insert(f.name.clone(), (mandatory, total));
                    ext_params.entry(tname.clone()).or_default().insert(
                        f.name.clone(),
                        f.params
                            .iter()
                            .map(|p| (p.name.clone(), p.ty.as_ref().and_then(ty_name)))
                            .collect(),
                    );
                }
            }
            }
            _ => {}
        }
        let_names_decl(&decl.node, &mut let_names);
    }
    links.sort();
    links.dedup();
    let mut children_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (child, parent) in &links {
        if child != parent {
            children_of.entry(parent.clone()).or_default().push(child.clone());
        }
    }
    let mut queue: Vec<(String, String)> =
        links.iter().filter(|(child, parent)| child != parent).cloned().collect();
    let mut head = 0;
    while head < queue.len() {
        let (child, parent) = queue[head].clone();
        head += 1;
        let mut changed = false;
        let additions: Vec<(String, (usize, usize))> = methods
            .get(&parent)
            .map(|parent_methods| {
                let child_map = methods.get(&child);
                parent_methods
                    .iter()
                    .filter(|(m, _)| child_map.is_none_or(|c| !c.contains_key(*m)))
                    .map(|(m, sig)| (m.clone(), *sig))
                    .collect()
            })
            .unwrap_or_default();
        if !additions.is_empty() {
            let child_map = methods.entry(child.clone()).or_default();
            for (m, sig) in additions {
                child_map.entry(m).or_insert(sig);
            }
            changed = true;
        }
        let field_additions: Vec<String> = fields
            .get(&parent)
            .map(|parent_fields| {
                let child_set = fields.get(&child);
                parent_fields
                    .iter()
                    .filter(|f| child_set.is_none_or(|c| !c.contains(*f)))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if !field_additions.is_empty() {
            let child_set = fields.entry(child.clone()).or_default();
            for f in field_additions {
                child_set.insert(f);
            }
            changed = true;
        }
        let field_type_additions: Vec<(String, String)> = field_types
            .get(&parent)
            .map(|parent_fields| {
                let child_map = field_types.get(&child);
                parent_fields
                    .iter()
                    .filter(|(f, _)| child_map.is_none_or(|c| !c.contains_key(*f)))
                    .map(|(f, t)| (f.clone(), t.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if !field_type_additions.is_empty() {
            let child_map = field_types.entry(child.clone()).or_default();
            for (f, t) in field_type_additions {
                child_map.entry(f).or_insert(t);
            }
            changed = true;
        }
        if changed {
            if let Some(kids) = children_of.get(&child) {
                for kid in kids {
                    queue.push((kid.clone(), child.clone()));
                }
            }
        }
    }
    let mut known_types = classes.clone();
    known_types.extend(methods.keys().cloned());
    known_types.extend(fields.keys().cloned());
    let mut checker = ScopeCheck {
        module,
        globals,
        consts,
        let_names,
        classes,
        methods,
        statics,
        fields,
        field_types,
        current_class: None,
        known_types,
        fn_rets,
        runtime_any,
        fn_arity,
        ctors,
        fn_params,
        method_params,
        ctor_params,
        ext_params,
        extensions,
        conforms,
        variants,
        async_fns,
        async_methods,
        scopes: Vec::new(),
        used_prelude: BTreeSet::new(),
        allow_this: false,
        expected: None,
        enum_hint: None,
        stmt_span: Span { start: 0, end: 0 },
        diags: Vec::new(),
    };
    for diag in runtime_issues {
        checker.diags.push(diag);
    }
    for decl in &module.decls {
        let key = scope_decl_key(&decl.node);
        if let Some((cache, changed)) = cache.as_mut()
            && let Some(key) = key.as_deref()
            && let Some(changed) = changed
            && !changed.iter().any(|c| c == key || c.starts_with(&format!("{key}.")))
            && let Some(cached) = cache.diags.get(key)
        {
            checker.diags.extend(cached.clone());
            continue;
        }
        let from = checker.diags.len();
        let file = decl_file(files, decl.span);
        match &decl.node {
            Decl::Fn(f) => {
                check_returns_for_fn(&mut checker, &f.params, &f.ret, &f.body, false, f.is_async, decl.span);
            }
            Decl::Class { name, members, .. } | Decl::Struct { name, members, .. } => {
                let outer_class = checker.current_class.take();
                checker.current_class =
                    Some(crate::prelude::short_name(name).to_string());
                let ctors = members
                    .iter()
                    .filter(|m| {
                        matches!(
                            &m.node,
                            ClassMember::Init { .. }
                        )
                    })
                    .count();
                if ctors > 1 {
                    checker.diags.push(
                        Diagnostic::new(Code::E108, "a class declares at most one constructor")
                            .with_span(checker.span(decl.span))
                            .with_hint("keep only one `init`, not both"),
                    );
                }
                for m in members {
                    match &m.node {
                        ClassMember::Method(f) => {
                            check_returns_for_fn(&mut checker, &f.params, &f.ret, &f.body, true, f.is_async, m.span);
                        }
                        ClassMember::Field(fd) => {
                            if let Some(t) = &fd.ty {
                                checker.deny_removed_ty(t, m.span);
                            }
                            if let Some(v) = &fd.value {
                                checker.walk_expr(v);
                            }
                        }
                        ClassMember::Init { params, body } => {
                            checker.walk_block_body(params, &None, body, true, false, m.span);
                        }
                        ClassMember::Deinit(b) => {
                            checker.scopes.push(BTreeMap::new());
                            let outer = checker.allow_this;
                            checker.allow_this = true;
                            checker.walk_block(b);
                            checker.allow_this = outer;
                            checker.scopes.pop();
                        }
                        ClassMember::OnReload { params, body } => {
                            checker.walk_block_body(params, &None, body, true, false, m.span);
                        }
                    }
                }
                checker.current_class = outer_class;
            }
            Decl::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    checker.deny_removed_ty(t, decl.span);
                }
                checker.walk_expr(value);
            }
            Decl::Record { fields, .. } => {
                for f in fields {
                    checker.deny_removed_ty(&f.ty, decl.span);
                }
            }
            Decl::Enum { members, .. } => {
                for m in members {
                    for p in &m.payload {
                        checker.deny_removed_ty(p, decl.span);
                    }
                }
            }
            _ => {}
        }
        tag_new(&mut checker.diags, from, file);
        if let Some((cache, _)) = cache.as_mut()
            && let Some(key) = key
        {
            cache.diags.insert(key, checker.diags[from..].to_vec());
        }
    }
    checker
}

pub fn prelude_uses(module: &Module) -> BTreeSet<String> {
    run_scope_check(module, &DeclFiles::new()).used_prelude
}

const CABI_SIGNATURE_HINT: &str = "change the signature to a C-representable one (Int, Float, Byte, Bool, String params, Pointer<Byte> with a `_len: Int` sibling, Int/Float/Bool/Void returns), pass the value as a `Pointer<Byte>` handle, or move this declaration out of the cabi file. `export struct`, `export class`, and `export enum` in the cabi file are package API and never become symbols.";

fn check_export_cabi(
    module: &Module,
    diags: &mut Vec<Diagnostic>,
    files: &DeclFiles,
    cabi_surface: Option<&Path>,
    surface_misuse: bool,
) {
    use crate::header::CABI;
    let mut seen = BTreeSet::new();
    let mut surface_fns = 0usize;
    // Canonicalize the surface once; decl files are canonicalized lazily
    // through this cache (many decls share one file).
    let surface_canon = cabi_surface
        .map(|s| std::fs::canonicalize(s).unwrap_or_else(|_| s.to_path_buf()));
    let mut surface_cache: BTreeMap<std::path::PathBuf, bool> = BTreeMap::new();
    for decl in &module.decls {
        let file = decl_file(files, decl.span);
        let in_surface = match (&surface_canon, file.as_deref()) {
            (Some(surface), Some(path)) => {
                *surface_cache.entry(path.to_path_buf()).or_insert_with(|| {
                    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()) == *surface
                })
            }
            _ => false,
        };
        if let Decl::ExportFrom(_) = &decl.node {
            if in_surface {
                diags.push(
                    Diagnostic::new(
                        Code::E108,
                        "an `export { ... } from` re-export writes no C symbol",
                    )
                    .with_span(decl.span)
                    .with_hint(
                        "declare a wrapper with a C-representable signature in the cabi file; the surface is declarations, not re-exports",
                    ),
                );
            }
            continue;
        }
        let f = match &decl.node {
            Decl::Fn(f) => f,
            _ => continue,
        };
        if f.access != Access::Export || f.is_test {
            continue;
        }
        if f.is_macro {
            continue;
        }
        if in_surface {
            surface_fns += 1;
        }
        if let Some(path) = file.as_deref()
            && path.to_string_lossy().starts_with("@std/")
        {
            continue;
        }
        if cabi_surface.is_some() && !in_surface {
            continue;
        }
        let from = diags.len();
        let short = f.name.rsplit('.').next().unwrap_or(&f.name).to_string();
        if !seen.insert(short.clone()) {
            diags.push(
                Diagnostic::new(Code::E108, format!("duplicate C export `{short}`"))
                    .with_span(decl.span),
            );
        }
        if f.is_async {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("export fn `{short}` is async and has no C ABI"),
                )
                .with_span(decl.span),
            );
        } else if f.throws {
            diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("export fn `{short}` cannot throw across the C boundary"),
                )
                .with_span(decl.span)
                .with_hint(
                    "return a status code or sentinel and report details with rnx_last_error()",
                ),
            );
        } else {
            let mut ok = true;
            for p in &f.params {
                let t = match &p.ty {
                    Some(t) => t,
                    None => {
                        diags.push(
                            Diagnostic::new(
                                Code::E108,
                                format!(
                                    "export fn `{short}` param `{}` needs a C-ABI type annotation",
                                    p.name
                                ),
                            )
                            .with_span(decl.span),
                        );
                        ok = false;
                        continue;
                    }
                };
                match CABI::of_ast(t) {
                    Some(CABI::Void) | None => {
                        let shown = ty_name(t).unwrap_or_else(|| "unknown".to_string());
                        let mut d = Diagnostic::new(
                            Code::E108,
                            format!(
                                "export fn `{short}` param `{}` has non-C-ABI type `{shown}`; use Int, Float, Byte, Bool, String, or Pointer<Byte>",
                                p.name
                            ),
                        )
                        .with_span(decl.span);
                        if cabi_surface.is_some() {
                            d = d.with_hint(CABI_SIGNATURE_HINT);
                        }
                        diags.push(d);
                        ok = false;
                    }
                    _ => {}
                }
            }
            if ok {
                for p in &f.params {
                    let is_ptr = p
                        .ty
                        .as_ref()
                        .is_some_and(|t| matches!(CABI::of_ast(t), Some(CABI::PtrByte)));
                    if !is_ptr {
                        continue;
                    }
                    let want = format!("{}_len", p.name);
                    let has_len = f.params.iter().any(|q| {
                        q.name == want
                            && q.ty
                                .as_ref()
                                .is_some_and(|t| matches!(CABI::of_ast(t), Some(CABI::Int)))
                    });
                    if !has_len {
                        diags.push(
                            Diagnostic::new(
                                Code::E108,
                                format!(
                                    "export fn `{short}` param `{}` is Pointer<Byte> without an explicit length; add `{want}: Int`",
                                    p.name
                                ),
                            )
                            .with_span(decl.span),
                        );
                    }
                }
            }
            match &f.ret {
                None => {
                    diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("export fn `{short}` needs a C-ABI return type annotation"),
                        )
                        .with_span(decl.span),
                    );
                }
                Some(t) => match CABI::of_ast(t) {
                    Some(CABI::Int) | Some(CABI::Float) | Some(CABI::Bool) | Some(CABI::Void) => {}
                    _ => {
                        let shown = ty_name(t).unwrap_or_else(|| "unknown".to_string());
                        let mut d = Diagnostic::new(
                            Code::E108,
                            format!(
                                "export fn `{short}` has non-C-ABI return type `{shown}`; use Int, Float, Byte, Bool, or Void",
                            ),
                        )
                        .with_span(decl.span);
                        if cabi_surface.is_some() {
                            d = d.with_hint(CABI_SIGNATURE_HINT);
                        }
                        diags.push(d);
                    }
                },
            }
        }
        tag_new(&mut *diags, from, file);
    }
    if let Some(surface) = cabi_surface
        && surface_fns == 0
        && !surface_misuse
    {
        diags.push(Diagnostic::new(
            Code::E108,
            format!("{}: the cabi surface declares no `export fn`", surface.display()),
        )
        .with_hint("add a wrapper with a C-representable signature, or remove `entries.cabi` from the manifest"));
    }
}

#[derive(Default)]
pub struct ScopeCache {
    diags: BTreeMap<String, Vec<Diagnostic>>,
}

impl ScopeCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.diags.clear();
    }
}

fn scope_decl_key(node: &Decl) -> Option<String> {
    match node {
        Decl::Fn(f) => Some(f.name.clone()),
        Decl::Class { name, .. }
        | Decl::Struct { name, .. }
        | Decl::Trait { name, .. }
        | Decl::Interface { name, .. }
        | Decl::Enum { name, .. }
        | Decl::Record { name, .. } => Some(name.clone()),
        _ => None,
    }
}

fn check_scopes(
    module: &Module,
    diags: &mut Vec<Diagnostic>,
    files: &DeclFiles,
    cache: Option<(&mut ScopeCache, Option<&BTreeSet<String>>)>,
) {
    let checker = run_scope_check_with(module, files, cache);
    diags.extend(checker.diags);
    diags.sort_by(|a, b| {
        a.code
            .as_str()
            .cmp(b.code.as_str())
            .then(a.message.cmp(&b.message))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_fn_wrapped_return_accepts_inner_value() {
        let module = crate::parser::Parser::parse_module(
            "async fn Twice(x: Int): Promise<Int> { return x * 2; }",
        )
        .unwrap();
        assert!(check(&module).iter().all(|d| d.code != Code::E304));
    }

    #[test]
    fn async_fn_bare_return_accepts_inner_value() {
        let module = crate::parser::Parser::parse_module(
            "async fn Twice(x: Int): Int { return x * 2; }",
        )
        .unwrap();
        assert!(check(&module).iter().all(|d| d.code != Code::E304));
    }

    #[test]
    fn plain_fn_wrapped_return_rejects_inner_value() {
        let module = crate::parser::Parser::parse_module(
            "fn Twice(x: Int): Promise<Int> { return x * 2; }",
        )
        .unwrap();
        assert!(check(&module).iter().any(|d| d.code == Code::E304));
    }
}

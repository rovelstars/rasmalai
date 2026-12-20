use cranelift::jit::Jit;
use diagnostics::Span;
use frontend::ast as A;
use std::collections::{BTreeMap, BTreeSet};

const SPARE_SLOTS: usize = 1024;
const EVAL_FN: &str = "__repl_eval";
const TYPE_FN: &str = "__repl_type";

pub enum ReplOut {
    Exit,
    Lines(Vec<String>),
}

#[derive(Clone)]
struct FnRecord {
    sig: String,
    body: u64,
}

#[derive(Clone)]
struct GlobalInfo {
    getter: String,
    init: Option<A::Expr>,
}

#[derive(Default)]
struct ReplStats {
    evals: usize,
    defined: usize,
    swapped: usize,
    errors: usize,
}

pub struct ReplSession {
    jit: Option<Jit>,
    defs: String,
    defs_decls: Vec<std::sync::Arc<A::Spanned<A::Decl>>>,
    fns: BTreeMap<String, FnRecord>,
    globals: BTreeMap<String, GlobalInfo>,
    verbose: bool,
    stats: ReplStats,
    cached_lir: Option<std::sync::Arc<lir::instr::Module>>,
    scope_cache: frontend::semantic::ScopeCache,
    taint_cache: frontend::unsafe_taint::TaintCache,
    prev_fingerprints: BTreeMap<std::sync::Arc<str>, Vec<u64>>,
    prev_sigs: BTreeMap<std::sync::Arc<str>, Vec<String>>,
    prev_global_names: BTreeSet<String>,
    base_module: Option<std::sync::Arc<A::Module>>,
    decl_files: diagnostics::DeclFiles,
    user_spans: Vec<(u32, u32)>,
    stdlib_seeded: bool,
    diag_snapshot: Option<crate::report::GraphSnapshot>,
    diag_sources: Vec<(std::path::PathBuf, String)>,
}

fn is_session_diag(user_spans: &[(u32, u32)], d: &diagnostics::Diagnostic) -> bool {
    match d.span {
        None => true,
        Some(span) => user_spans
            .iter()
            .any(|(start, end)| span.start >= *start && span.end <= *end),
    }
}

fn zero_span() -> Span {
    Span { start: 0, end: 0 }
}

fn spanned<T>(node: T) -> A::Spanned<T> {
    A::Spanned { node, span: zero_span() }
}

fn err(text: String) -> diagnostics::Diagnostic {
    diagnostics::Diagnostic::new(diagnostics::Code::E108, text)
}

pub fn needs_more(input: &str) -> bool {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut line_comment = false;
    let mut prev_slash = false;
    for c in input.chars() {
        if line_comment {
            if c == '\n' {
                line_comment = false;
            }
            continue;
        }
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if prev_slash {
            prev_slash = false;
            if c == '/' {
                line_comment = true;
                continue;
            }
        } else if c == '/' {
            prev_slash = true;
            continue;
        }
        match c {
            '"' => in_str = true,
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth -= 1,
            _ => {}
        }
    }
    if depth > 0 || in_str {
        return true;
    }
    let t = input.trim_end();
    if t.is_empty() || prev_slash {
        return false;
    }
    let last = t.chars().last().unwrap_or(' ');
    matches!(last, '+' | '-' | '*' | '/' | '%' | ',' | '=' | '&' | '|' | '<' | '>' | '^' | '?' | ':')
}

fn sig_key_of(f: &A::FnDecl) -> String {
    format!("{:?}|{:?}|{}", f.params.iter().map(|p| &p.ty).collect::<Vec<_>>(), f.ret, f.throws)
}

struct Rewriter<'x> {
    globals: &'x BTreeMap<String, GlobalInfo>,
    bound: Vec<BTreeSet<String>>,
}

impl Rewriter<'_> {
    fn is_bound(&self, name: &str) -> bool {
        self.bound.iter().any(|s| s.contains(name))
    }

    fn bind_here(&mut self, name: &str) {
        if let Some(top) = self.bound.last_mut() {
            top.insert(name.to_string());
        }
    }

    fn rewrite_block(&mut self, b: &mut A::Block) {
        self.bound.push(BTreeSet::new());
        for s in &mut b.stmts {
            self.rewrite_stmt(s);
        }
        self.bound.pop();
    }

    fn rewrite_stmt(&mut self, s: &mut A::Spanned<A::Stmt>) {
        match &mut s.node {
            A::Stmt::Var { value, name, .. } => {
                self.rewrite_expr(value);
                self.bind_here(name);
            }
            A::Stmt::DestructureTuple { names, value, .. } => {
                self.rewrite_expr(value);
                for n in names {
                    self.bind_here(n);
                }
            }
            A::Stmt::DestructureRecord { fields, rest, value } => {
                self.rewrite_expr(value);
                for (_, n) in fields {
                    self.bind_here(n);
                }
                if let Some(r) = rest {
                    self.bind_here(r);
                }
            }
            A::Stmt::DestructureArray { names, rest, value } => {
                self.rewrite_expr(value);
                for n in names {
                    self.bind_here(n);
                }
                if let Some(r) = rest {
                    self.bind_here(r);
                }
            }
            A::Stmt::Assign { target, value, .. } => {
                self.rewrite_expr(target);
                self.rewrite_expr(value);
            }
            A::Stmt::Expr(e) | A::Stmt::Return(Some(e)) | A::Stmt::Assert(e) | A::Stmt::Throw(Some(e)) => {
                self.rewrite_expr(e);
            }
            A::Stmt::If { cond, then, otherwise } => {
                let is_let = matches!(cond, A::IfCond::Let { .. });
                match cond {
                    A::IfCond::Expr(e) => self.rewrite_expr(e),
                    A::IfCond::Let { name, value } => {
                        self.rewrite_expr(value);
                        self.bound.push(BTreeSet::from([name.to_string()]));
                        self.rewrite_block(then);
                        self.bound.pop();
                    }
                }
                if !is_let {
                    self.rewrite_block(then);
                }
                if let Some(e) = otherwise {
                    match e {
                        A::Else::Block(b) => self.rewrite_block(b),
                        A::Else::If(s) => self.rewrite_stmt(s),
                    }
                }
            }
            A::Stmt::For { binding, iter, body } => {
                self.rewrite_expr(iter);
                let mut names = BTreeSet::new();
                match binding {
                    A::ForBinding::One(n) => {
                        names.insert(n.to_string());
                    }
                    A::ForBinding::Many(ns) => {
                        names.extend(ns.iter().map(|n| n.to_string()));
                    }
                }
                self.bound.push(names);
                self.rewrite_block(body);
                self.bound.pop();
            }
            A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
                self.rewrite_expr(cond);
                self.rewrite_block(body);
            }
            A::Stmt::Switch { scrutinee, cases, default } => {
                self.rewrite_expr(scrutinee);
                for c in cases {
                    self.rewrite_pattern(&mut c.pattern);
                    if let Some(g) = &mut c.guard {
                        self.rewrite_expr(g);
                    }
                    self.bound.push(BTreeSet::new());
                    for st in &mut c.body {
                        self.rewrite_stmt(st);
                    }
                    self.bound.pop();
                }
                if let Some(d) = default {
                    self.bound.push(BTreeSet::new());
                    for st in d {
                        self.rewrite_stmt(st);
                    }
                    self.bound.pop();
                }
            }
            A::Stmt::Guard { name, value, otherwise } => {
                self.rewrite_expr(value);
                self.bind_here(name);
                self.rewrite_block(otherwise);
            }
            A::Stmt::Try { body, catch, finally } => {
                self.rewrite_block(body);
                if let Some((n, b)) = catch {
                    self.bound.push(BTreeSet::from([n.to_string()]));
                    self.rewrite_block(b);
                    self.bound.pop();
                }
                if let Some(f) = finally {
                    self.rewrite_block(f);
                }
            }
            A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) => self.rewrite_block(b),
            A::Stmt::ArenaBlock { arena, body } => {
                self.rewrite_expr(arena);
                self.rewrite_block(body);
            }
            _ => {}
        }
    }

    fn rewrite_pattern(&mut self, p: &mut A::Pattern) {
        match p {
            A::Pattern::Literal(e) => self.rewrite_expr(e),
            A::Pattern::Range { lo, hi, .. } => {
                self.rewrite_expr(lo);
                self.rewrite_expr(hi);
            }
            A::Pattern::Enum { args, .. } => {
                for a in args {
                    self.rewrite_pattern(a);
                }
            }
            _ => {}
        }
    }

    fn rewrite_fn_body(&mut self, params: &[A::Param], body: &mut A::FnBody) {
        let names: BTreeSet<String> = params.iter().map(|p| p.name.to_string()).collect();
        self.bound.push(names);
        match body {
            A::FnBody::Block(b) => self.rewrite_block(b),
            A::FnBody::Expr(e) => self.rewrite_expr(e),
        }
        self.bound.pop();
    }

    fn rewrite_args(&mut self, args: &mut [A::CallArg]) {
        for a in args {
            self.rewrite_expr(&mut a.value);
        }
    }

    fn rewrite_expr(&mut self, e: &mut A::Spanned<A::Expr>) {
        if let A::Expr::Ident(name) = &e.node {
            if let Some(info) = self.globals.get(&**name) {
                if !self.is_bound(name) {
                    let getter = info.getter.clone();
                    let span = e.span;
                    e.node = A::Expr::Call {
                        callee: Box::new(A::Spanned { node: A::Expr::Ident(getter.into()), span }),
                        type_args: Vec::new(),
                        args: Vec::new(),
                        trailing: None,
                    };
                    return;
                }
            } else {
                return;
            }
        }
        match &mut e.node {
            A::Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs);
                self.rewrite_expr(rhs);
            }
            A::Expr::Unary { rhs, .. } | A::Expr::Await(rhs) | A::Expr::Propagate(rhs) => {
                self.rewrite_expr(rhs);
            }
            A::Expr::Ternary { cond, then, otherwise } => {
                self.rewrite_expr(cond);
                self.rewrite_expr(then);
                self.rewrite_expr(otherwise);
            }
            A::Expr::Coalesce { lhs, rhs } => {
                self.rewrite_expr(lhs);
                self.rewrite_expr(rhs);
            }
            A::Expr::OptChain { base, .. } => self.rewrite_expr(base),
            A::Expr::OptCall { base, args, .. } => {
                self.rewrite_expr(base);
                self.rewrite_args(args);
            }
            A::Expr::Range { lo, hi, .. } => {
                self.rewrite_expr(lo);
                self.rewrite_expr(hi);
            }
            A::Expr::Call { callee, args, trailing, .. } => {
                self.rewrite_expr(callee);
                self.rewrite_args(args);
                if let Some(b) = trailing {
                    self.rewrite_block(b);
                }
            }
            A::Expr::New { args, .. } => self.rewrite_args(args),
            A::Expr::Index { base, index } => {
                self.rewrite_expr(base);
                self.rewrite_expr(index);
            }
            A::Expr::Member { base, .. } | A::Expr::TupleGet { base, .. } => self.rewrite_expr(base),
            A::Expr::Cast { expr, .. } | A::Expr::Is { base: expr, .. } => self.rewrite_expr(expr),
            A::Expr::Macro { args, .. } => {
                for a in args {
                    self.rewrite_expr(a);
                }
            }
            A::Expr::Closure { params, body, .. } => self.rewrite_fn_body(params, body),
            A::Expr::UnsafeBlock(b) => self.rewrite_block(b),
            A::Expr::Tuple(es) => {
                for x in es {
                    self.rewrite_expr(x);
                }
            }
            A::Expr::Bytes(_) => {}
            A::Expr::Array(elems) => {
                for el in elems {
                    self.rewrite_expr(&mut el.expr);
                }
            }
            A::Expr::Record(fs) => {
                for e in fs {
                    self.rewrite_expr(e.value_mut());
                }
            }
            A::Expr::MapLiteral(fs) => {
                for e in fs {
                    self.rewrite_expr(e.value_mut());
                }
            }
            A::Expr::Interp(parts) => {
                for p in parts {
                    if let A::InterpPart::Expr(x) = p {
                        self.rewrite_expr(x);
                    }
                }
            }
            A::Expr::Switch { scrutinee, cases, default } => {
                self.rewrite_expr(scrutinee);
                for c in cases {
                    self.rewrite_pattern(&mut c.pattern);
                    if let Some(g) = &mut c.guard {
                        self.rewrite_expr(g);
                    }
                    match &mut c.body {
                        A::SwitchExprBody::Expr(x) => self.rewrite_expr(x),
                        A::SwitchExprBody::Block(b) => self.rewrite_block(b),
                    }
                }
                if let Some(d) = default {
                    match d {
                        A::SwitchExprBody::Expr(x) => self.rewrite_expr(x),
                        A::SwitchExprBody::Block(b) => self.rewrite_block(b),
                    }
                }
            }
            _ => {}
        }
    }
}

struct Prepared {
    has_eval: bool,
    eval_off: Option<usize>,
    ast_fns: Vec<String>,
}

struct FnvWriter(u64);

impl std::fmt::Write for FnvWriter {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for &b in s.as_bytes() {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Ok(())
    }
}

fn body_fingerprint(body: &A::FnBody) -> u64 {
    let mut w = FnvWriter(0xcbf2_9ce4_8422_2325);
    let _ = std::fmt::Write::write_fmt(&mut w, format_args!("{body:?}"));
    w.0
}

// Same FNV-1a over Spanned<Decl> Debug as semantic decl_fingerprint; repl diffing only needs self-consistency across evals.
fn decl_fingerprint(decl: &A::Spanned<A::Decl>) -> u64 {
    let mut w = FnvWriter(0xcbf2_9ce4_8422_2325);
    let _ = std::fmt::Write::write_fmt(&mut w, format_args!("{decl:?}"));
    w.0
}

fn cache_decl_name(node: &A::Decl) -> Option<std::sync::Arc<str>> {
    match node {
        A::Decl::Fn(f) => Some(f.name.clone()),
        A::Decl::Class { name, .. }
        | A::Decl::Struct { name, .. }
        | A::Decl::Trait { name, .. }
        | A::Decl::Interface { name, .. }
        | A::Decl::Enum { name, .. }
        | A::Decl::Record { name, .. } => Some(name.clone()),
        _ => None,
    }
}

fn fn_cache_sig(f: &A::FnDecl) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{}|{}|{}|{}|{}|{}",
        f.type_params, f.params, f.ret, f.access, f.throws, f.is_async, f.is_unsafe, f.is_static,
        f.is_test, f.is_bench
    )
}

fn member_shape(m: &A::ClassMember) -> String {
    match m {
        A::ClassMember::Field(fd) => {
            format!("field:{}:{:?}:{}:{:?}", fd.name, fd.ty, fd.mutable, fd.access)
        }
        A::ClassMember::Method(f) => format!("method:{}:{}", f.name, fn_cache_sig(f)),
        A::ClassMember::Init { params, .. } => format!("init:{params:?}"),
        A::ClassMember::Deinit(_) => "deinit".to_string(),
        A::ClassMember::OnReload { params, .. } => format!("onreload:{params:?}"),
    }
}

fn member_shapes(members: &[A::Spanned<A::ClassMember>]) -> String {
    format!("{:?}", members.iter().map(|m| member_shape(&m.node)).collect::<Vec<_>>())
}

fn cache_sig_key(node: &A::Decl) -> Option<(std::sync::Arc<str>, String)> {
    match node {
        A::Decl::Fn(f) => Some((f.name.clone(), fn_cache_sig(f))),
        A::Decl::Class { name, type_params, extends, with, members, .. } => Some((
            name.clone(),
            format!(
                "class:{type_params:?}|{extends:?}|{with:?}|{}",
                member_shapes(members)
            ),
        )),
        A::Decl::Struct { name, type_params, members, .. } => Some((
            name.clone(),
            format!("struct:{type_params:?}|{}", member_shapes(members)),
        )),
        A::Decl::Trait { name, members, .. } => {
            Some((name.clone(), format!("trait:{}", member_shapes(members))))
        }
        A::Decl::Interface { name, type_params, members, .. } => Some((
            name.clone(),
            format!("interface:{type_params:?}|{}", member_shapes(members)),
        )),
        A::Decl::Enum { name, type_params, members, .. } => Some((
            name.clone(),
            format!(
                "enum:{type_params:?}|{:?}",
                members
                    .iter()
                    .map(|m| format!("{}:{:?}", m.name, m.payload))
                    .collect::<Vec<_>>()
            ),
        )),
        A::Decl::Record { name, type_params, fields, .. } => Some((
            name.clone(),
            format!(
                "record:{type_params:?}|{:?}",
                fields
                    .iter()
                    .map(|f| format!("{}:{:?}", f.name, f.ty))
                    .collect::<Vec<_>>()
            ),
        )),
        A::Decl::Const { name, ty, value, .. } => {
            Some((name.clone(), format!("const:{ty:?}|{:?}", value.node)))
        }
        _ => None,
    }
}

fn fingerprint_maps(
    module: &A::Module,
) -> (BTreeMap<std::sync::Arc<str>, Vec<u64>>, BTreeMap<std::sync::Arc<str>, Vec<String>>) {
    let mut fingerprints: BTreeMap<std::sync::Arc<str>, Vec<u64>> = BTreeMap::new();
    let mut sigs: BTreeMap<std::sync::Arc<str>, Vec<String>> = BTreeMap::new();
    for decl in module.decls.iter() {
        if let Some(name) = cache_decl_name(&decl.node) {
            fingerprints.entry(name).or_default().push(decl_fingerprint(decl));
        }
        if let Some((name, sig)) = cache_sig_key(&decl.node) {
            sigs.entry(name).or_default().push(sig);
        }
    }
    for fps in fingerprints.values_mut() {
        fps.sort_unstable();
    }
    for keys in sigs.values_mut() {
        keys.sort();
        keys.dedup();
    }
    (fingerprints, sigs)
}

fn is_exempt_cache_name(name: &str) -> bool {
    name.starts_with("__repl_g_") || name == EVAL_FN || name == TYPE_FN
}

fn semantic_changed(
    prev_fingerprints: &BTreeMap<std::sync::Arc<str>, Vec<u64>>,
    curr_fingerprints: &BTreeMap<std::sync::Arc<str>, Vec<u64>>,
    prev_sigs: &BTreeMap<std::sync::Arc<str>, Vec<String>>,
    curr_sigs: &BTreeMap<std::sync::Arc<str>, Vec<String>>,
    prev_globals: &BTreeSet<String>,
    curr_globals: &BTreeSet<String>,
    import_branch: bool,
) -> Option<BTreeSet<String>> {
    if import_branch || prev_globals != curr_globals {
        return None;
    }
    for name in curr_fingerprints.keys() {
        if !prev_fingerprints.contains_key(name) && !is_exempt_cache_name(name) {
            return None;
        }
    }
    for name in prev_fingerprints.keys() {
        if !curr_fingerprints.contains_key(name) && !is_exempt_cache_name(name) {
            return None;
        }
    }
    for (name, sigs) in curr_sigs {
        if is_exempt_cache_name(name) {
            continue;
        }
        match prev_sigs.get(name) {
            None => return None,
            Some(prev) if prev != sigs => return None,
            _ => {}
        }
    }
    for name in prev_sigs.keys() {
        if !curr_sigs.contains_key(name) && !is_exempt_cache_name(name) {
            return None;
        }
    }
    let mut changed = BTreeSet::new();
    for (name, fps) in curr_fingerprints {
        if prev_fingerprints.get(name) != Some(fps) {
            changed.insert((**name).to_string());
        }
    }
    for name in prev_fingerprints.keys() {
        if !curr_fingerprints.contains_key(name) {
            changed.insert((**name).to_string());
        }
    }
    Some(changed)
}

fn repl_entry_path() -> std::path::PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("repl.rnx")
}

impl ReplSession {
    pub fn new() -> Self {
        ReplSession {
            jit: None,
            defs: String::new(),
            defs_decls: Vec::new(),
            fns: BTreeMap::new(),
            globals: BTreeMap::new(),
            verbose: false,
            stats: ReplStats::default(),
            cached_lir: None,
            scope_cache: frontend::semantic::ScopeCache::new(),
            taint_cache: frontend::unsafe_taint::TaintCache::new(),
            prev_fingerprints: BTreeMap::new(),
            prev_sigs: BTreeMap::new(),
            prev_global_names: BTreeSet::new(),
            base_module: None,
            decl_files: diagnostics::DeclFiles::new(),
            user_spans: Vec::new(),
            stdlib_seeded: false,
            diag_snapshot: None,
            diag_sources: Vec::new(),
        }
    }

    fn clear_semantic_caches(&mut self) {
        self.scope_cache.clear();
        self.taint_cache.clear();
    }

    fn clear_semantic_state(&mut self) {
        self.clear_semantic_caches();
        self.prev_fingerprints.clear();
        self.prev_sigs.clear();
        self.prev_global_names.clear();
    }

    fn reset_state(&mut self) {
        self.jit = None;
        self.defs.clear();
        self.defs_decls.clear();
        self.fns.clear();
        self.globals.clear();
        self.cached_lir = None;
        self.clear_semantic_state();
        self.base_module = None;
        self.decl_files = diagnostics::DeclFiles::new();
        self.user_spans.clear();
        self.diag_snapshot = None;
        self.diag_sources.clear();
    }

    // The session slot keeps the pristine parsed module for the next eval;
    // prepare and desugar mutate the working copy, so it must never alias
    // the slot. try_unwrap only succeeds for a sole owner, which the slot
    // retention prevents here; the shared case clones, as before.
    fn working_base_module(&self) -> A::Module {
        let base = self.base_module.clone().expect("base module initialized above");
        match std::sync::Arc::try_unwrap(base) {
            Ok(m) => m,
            Err(shared) => (*shared).clone(),
        }
    }

    fn saved_session_state(
        &self,
    ) -> (BTreeMap<String, GlobalInfo>, BTreeMap<String, FnRecord>) {
        (self.globals.clone(), self.fns.clone())
    }

    fn restore_session_state(
        &mut self,
        saved: (BTreeMap<String, GlobalInfo>, BTreeMap<String, FnRecord>),
    ) {
        self.globals = saved.0;
        self.fns = saved.1;
    }

    // Eval graphs are built in memory under a cwd-anchored entry path, so
    // rust deps declared by @std packages (parley, winit, ...) have no lock
    // layout to resolve wrappers from. Seed them once from the stdlib
    // tree's own configs: resolve_rust_graph_for_configs writes the layout
    // marker under the stdlib root's .rnx-cache and the shims into the
    // global bridge store, without writing any lock file into the tree.
    // When a layout marker already exists under the stdlib root (or the
    // consumer project) generation is skipped.
    fn seed_stdlib_wrappers(&mut self) {
        if self.stdlib_seeded {
            return;
        }
        self.stdlib_seeded = true;
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let anchor = frontend::fetch::cache_anchor(&cwd);
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(vendor) = std::env::var(frontend::fetch::LOCAL_VENDOR_ENV)
            && !vendor.trim().is_empty()
        {
            candidates.push(std::path::PathBuf::from(vendor));
        }
        if let Some(app_dir) = frontend::fetch::local_override_dir("@std/app", &anchor)
            && let Some(parent) = app_dir.parent()
        {
            candidates.push(parent.to_path_buf());
        }
        let Some(root) = candidates.into_iter().find_map(|c| {
            let c = std::fs::canonicalize(&c).unwrap_or(c);
            c.join("Project.config").is_file().then_some(c)
        }) else {
            return;
        };
        let owned: Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> =
            match frontend::project::load_manifest(&root) {
                Ok(Some(manifest)) => match &manifest.workspace {
                    Some(ws) => match frontend::project::resolve_workspace_members(&root, ws) {
                        Ok(members) => members.into_values().collect(),
                        Err(_) => Vec::new(),
                    },
                    None => match frontend::project::ProjectConfig::load_from_dir(&root) {
                        Ok(Some(cfg)) => vec![(root.clone(), cfg)],
                        _ => Vec::new(),
                    },
                },
                _ => Vec::new(),
            };
        let configs: Vec<(&std::path::Path, &frontend::project::ProjectConfig)> = owned
            .iter()
            .filter(|(dir, cfg)| !frontend::rustdep::graph::requests_from_config(cfg, dir).is_empty())
            .map(|(dir, cfg)| (dir.as_path(), &**cfg))
            .collect();
        if configs.is_empty() {
            return;
        }
        let consumer = frontend::project::find_project_root(&cwd);
        let missing = configs.iter().any(|(dir, cfg)| {
            frontend::rustdep::graph::requests_from_config(cfg, dir).iter().any(|req| {
                let name = req.name.as_str();
                frontend::rustdep::rustdoc::wrapper_path(&root, name).is_none()
                    && consumer
                        .as_ref()
                        .is_none_or(|r| frontend::rustdep::rustdoc::wrapper_path(r, name).is_none())
            })
        });
        if missing {
            let _ = frontend::deplock::resolve_rust_graph_for_configs(&root, &configs);
        }
    }

    fn set_diag_source(&mut self, root: &std::path::Path, source: &str) {
        self.diag_snapshot = Some(crate::report::GraphSnapshot {
            root: root.to_path_buf(),
            files: vec![(root.to_path_buf(), Vec::new())],
        });
        self.diag_sources = vec![(root.to_path_buf(), source.to_string())];
    }

    fn finish_parse(
        &mut self,
        g: frontend::modules::ModuleGraph,
        entry_source: &str,
    ) -> Result<(A::Module, usize, diagnostics::DeclFiles, Vec<(u32, u32)>), Vec<String>> {
        let root_count = g.files.iter().find(|f| f.path == g.root).map(|f| f.module.decls.len()).unwrap_or(0);
        let root_spans: Vec<(u32, u32)> = g
            .files
            .iter()
            .find(|f| f.path == g.root)
            .map(|f| f.module.decls.iter().map(|d| (d.span.start, d.span.end)).collect())
            .unwrap_or_default();
        let decl_files = frontend::modules::merged_decl_files(&g);
        self.diag_snapshot = Some(crate::report::GraphSnapshot::from_graph(&g));
        let mut sources = crate::report::load_sources(&g);
        for s in &mut sources {
            if s.0 == g.root {
                s.1 = entry_source.to_string();
            }
        }
        self.diag_sources = sources;
        let mut m = g.resolve_owned().map_err(|e| vec![e]).map_err(|e| self.render_errors(&e))?;
        frontend::harness::strip_tests(&mut m);
        frontend::harness::strip_benches(&mut m);
        Ok((m, root_count, decl_files, root_spans))
    }

    fn parse_base(
        &mut self,
    ) -> Result<(A::Module, usize, diagnostics::DeclFiles, Vec<(u32, u32)>), Vec<String>> {
        let keep = crate::harness_prelude_keep();
        let g = frontend::modules::ModuleGraph::from_source_graph_with_keep("", &keep)
            .map_err(|e| self.render_errors(&[e]))?;
        self.finish_parse(g, "")
    }

    fn parse_import_candidate(
        &mut self,
        entry_module: A::Module,
        candidate_source: &str,
        diag_source: &str,
    ) -> Result<(A::Module, usize, diagnostics::DeclFiles, Vec<(u32, u32)>), Vec<String>> {
        if candidate_source.contains("@std/") {
            self.seed_stdlib_wrappers();
        }
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let entry = cwd.join("repl.rnx");
        let keep = crate::harness_prelude_keep();
        let g = frontend::modules::ModuleGraph::from_parsed_graph_with_keep(
            &cwd,
            &entry,
            vec![(entry.clone(), entry_module)],
            &keep,
        )
        .map_err(|e| {
            self.set_diag_source(&entry, diag_source);
            self.render_errors(&[e])
        })?;
        self.finish_parse(g, diag_source)
    }

    fn render_errors(&mut self, errs: &[diagnostics::Diagnostic]) -> Vec<String> {
        self.stats.errors += 1;
        let theme = diagnostics::theme::AuraTheme::active();
        if let Some(snapshot) = self.diag_snapshot.clone() {
            let failure = crate::report::CompileFailure {
                diags: errs.to_vec(),
                snapshot: Some(snapshot.clone()),
                sources: self.diag_sources.clone(),
            };
            return crate::report::render_compile_failure(&theme, &snapshot.root, &failure)
                .lines()
                .map(|l| l.to_string())
                .collect();
        }
        let path = std::path::Path::new("repl.rnx");
        let failure = crate::report::CompileFailure::new(errs.to_vec(), None);
        crate::report::render_compile_failure(&theme, path, &failure)
            .lines()
            .map(|l| l.to_string())
            .collect()
    }

    pub fn eval(&mut self, block: &str) -> ReplOut {
        let timing = std::env::var_os("RNX_REPL_TIMING").is_some();
        let mut step = timing.then(std::time::Instant::now);
        let tick = |step: &mut Option<std::time::Instant>, label: &str| {
            if let Some(start) = *step {
                eprintln!("[repl] {label}: {}ms", start.elapsed().as_millis());
                *step = Some(std::time::Instant::now());
            }
        };
        let t = block.trim();
        if t.is_empty() {
            return ReplOut::Lines(Vec::new());
        }
        if let Some(out) = self.directive(t) {
            return out;
        }
        if let Some(rest) = t.strip_prefix(":type ") {
            return ReplOut::Lines(self.type_of(rest.trim()));
        }
        self.stats.evals += 1;
        if self.base_module.is_none() {
            match self.parse_base() {
                Ok((m, _, files, spans)) => {
                    self.base_module = Some(std::sync::Arc::new(m));
                    self.decl_files = files;
                    self.user_spans = spans;
                }
                Err(lines) => {
                    self.clear_semantic_state();
                    return ReplOut::Lines(lines);
                }
            }
        }
        let block = match frontend::parser::Parser::parse_module_all(t) {
            Ok(m) => m,
            Err(es) => {
                let entry = repl_entry_path();
                self.set_diag_source(&entry, t);
                self.clear_semantic_state();
                return ReplOut::Lines(self.render_errors(&es));
            }
        };
        let runtime_rejections: Vec<diagnostics::Diagnostic> =
            frontend::security::collect_runtime_imports(&block)
                .iter()
                .map(|r| {
                    frontend::security::runtime_frame_rejection(&r.module, &r.symbol, r.span)
                })
                .collect();
        let mut module;
        let new_start;
        let mut parsed_part: Option<Vec<std::sync::Arc<A::Spanned<A::Decl>>>> = None;
        let mut graph_files: Option<diagnostics::DeclFiles> = None;
        let mut graph_spans: Option<Vec<(u32, u32)>> = None;
        let block_spans: Vec<(u32, u32)> =
            block.decls.iter().map(|d| (d.span.start, d.span.end)).collect();
        let import_branch = block.decls.iter().any(|d| matches!(d.node, A::Decl::Import(_)));
        if import_branch {
            let candidate = if self.defs.is_empty() {
                t.to_string()
            } else {
                format!("{}\n{t}", self.defs)
            };
            let mut entry_decls = self.defs_decls.clone();
            entry_decls.extend(block.decls.iter().cloned());
            parsed_part = Some(
                entry_decls
                    .iter()
                    .filter(|d| {
                        !matches!(&d.node, A::Decl::Stmt(s) if matches!(s.node, A::Stmt::Expr(_)))
                    })
                    .cloned()
                    .collect(),
            );
            let entry_module = A::Module {
                inner_attrs: block.inner_attrs.clone(),
                decls: std::sync::Arc::from(entry_decls),
                docs: block.docs.clone(),
                warnings: block.warnings.clone(),
                explicit_std_collections: false,
            };
            match self.parse_import_candidate(entry_module, &candidate, t) {
                Ok((m, count, files, spans)) => {
                    module = m;
                    new_start = count;
                    graph_files = Some(files);
                    graph_spans = Some(spans);
                }
                Err(lines) => {
                    self.clear_semantic_state();
                    return ReplOut::Lines(lines);
                }
            }
        } else {
            module = self.working_base_module();
            new_start = module.decls.len();
            parsed_part = Some(
                block
                    .decls
                    .iter()
                    .filter(|d| {
                        !matches!(&d.node, A::Decl::Stmt(s) if matches!(s.node, A::Stmt::Expr(_)))
                    })
                    .cloned()
                    .collect(),
            );
            let mut decls = module.decls.to_vec();
            decls.extend(block.decls.iter().cloned());
            module.decls = std::sync::Arc::from(decls);
        }
        tick(&mut step, "parse");
        let mut macro_opts = frontend::macros::MacroOptions::new(
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        );
        let macro_diags = frontend::macros::expand_syntax(&mut module, &mut macro_opts);
        if let Some(e) = macro_diags.into_iter().find(|d| !d.code.is_warning()) {
            self.clear_semantic_state();
            return ReplOut::Lines(self.render_errors(&[e]));
        }
        // The graph-merged module (stdlib decls included) is the only base
        // later import-free calls can resolve imported names against.
        // prepare() below rewrites it in place, so snapshot it first and
        // install it as the session base only if this eval commits.
        let graph_base = import_branch.then(|| A::Module {
            inner_attrs: module.inner_attrs.clone(),
            decls: std::sync::Arc::from(
                module
                    .decls
                    .iter()
                    .filter(|d| {
                        !matches!(&d.node, A::Decl::Stmt(s) if matches!(s.node, A::Stmt::Expr(_)))
                    })
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            docs: module.docs.clone(),
            warnings: module.warnings.clone(),
            explicit_std_collections: module.explicit_std_collections,
        });
        let saved = self.saved_session_state();
        let prepared = match self.prepare(&mut module, new_start, t.len(), t.len(), EVAL_FN) {
            Ok(p) => p,
            Err(e) => {
                self.restore_session_state(saved);
                self.clear_semantic_state();
                return ReplOut::Lines(self.render_errors(&[e]));
            }
        };
        tick(&mut step, "prepare");
        let desugar_errs = {
            let files = graph_files.as_ref().unwrap_or(&self.decl_files);
            frontend::desugar::desugar_with_files(&mut module, files)
        };
        tick(&mut step, "desugar");
        if !desugar_errs.is_empty() {
            self.restore_session_state(saved);
            self.clear_semantic_state();
            return ReplOut::Lines(self.render_errors(&desugar_errs));
        }
        let mut sem_errs = Vec::new();
        let mut keep_spans: Vec<(u32, u32)> = self.user_spans.clone();
        if let Some(spans) = &graph_spans {
            keep_spans = spans.clone();
        } else {
            keep_spans.extend(block_spans.iter().copied());
        }
        let (curr_fingerprints, curr_sigs) = fingerprint_maps(&module);
        let curr_globals: BTreeSet<String> = self.globals.keys().cloned().collect();
        let sem_changed = match semantic_changed(
            &self.prev_fingerprints,
            &curr_fingerprints,
            &self.prev_sigs,
            &curr_sigs,
            &self.prev_global_names,
            &curr_globals,
            import_branch,
        ) {
            Some(changed) => Some(changed),
            None => {
                self.clear_semantic_caches();
                None
            }
        };
        let files_for_check = graph_files.as_ref().unwrap_or(&self.decl_files);
        for d in frontend::semantic::check_with_files_and_surface_cached(
            &module,
            files_for_check,
            None,
            &mut self.taint_cache,
            &mut self.scope_cache,
            sem_changed.as_ref(),
        ) {
            if !d.code.is_warning() && is_session_diag(&keep_spans, &d) {
                sem_errs.push(d);
            }
        }
        sem_errs.extend(runtime_rejections);
        tick(&mut step, "semantic");
        if !sem_errs.is_empty() {
            self.restore_session_state(saved);
            self.clear_semantic_state();
            return ReplOut::Lines(self.render_errors(&sem_errs));
        }
        let changed: BTreeSet<String> = prepared
            .ast_fns
            .iter()
            .cloned()
            .chain(std::iter::once(EVAL_FN.to_string()))
            .collect();
        let lowered = match self.cached_lir.take() {
            Some(prev) => {
                // A shared prev must stay in the cache across this call: the
                // old code restored it before lowering, so a failure kept it
                // for the next eval. Restoring only when shared keeps the
                // unique case on the drain path inside _arc_owned (and keeps
                // its cache-empty-on-error behavior), at the cost of one Arc
                // refcount bump instead of a whole-Module clone.
                if std::sync::Arc::strong_count(&prev) > 1 {
                    self.cached_lir = Some(prev.clone());
                }
                lir::lower::lower_incremental_arc_owned(&module, prev, &changed)
            }
            None => lir::lower::lower(&module),
        };
        let lowered = match lowered {
            Ok(l) => l,
            Err(e) => {
                self.restore_session_state(saved);
                self.clear_semantic_state();
                return ReplOut::Lines(self.render_errors(&[e]));
            }
        };
        tick(&mut step, "lower");
        if let Some(e) = lir::verify::verify(&lowered).into_iter().next() {
            self.restore_session_state(saved);
            self.clear_semantic_state();
            return ReplOut::Lines(self.render_errors(&[e]));
        }
        let lowered = std::sync::Arc::new(lowered);
        self.cached_lir = Some(lowered.clone());
        let mut out = match self.sync(&lowered, &prepared.ast_fns, &module) {
            Ok(v) => v,
            Err(e) => {
                self.restore_session_state(saved);
                self.clear_semantic_state();
                return ReplOut::Lines(self.render_errors(&[e]));
            }
        };
        tick(&mut step, "sync");
        self.prev_fingerprints = curr_fingerprints;
        self.prev_sigs = curr_sigs;
        self.prev_global_names = curr_globals;
        self.commit_defs(t, &prepared, parsed_part, graph_base, graph_files, graph_spans);
        self.refresh_records(&module, &prepared.ast_fns);
        if prepared.has_eval {
            match self.run_eval(&lowered) {
                Ok(Some(line)) => {
                    if self.verbose || !is_opaque_value(&line) {
                        out.push(result_line(&line));
                    }
                }
                Ok(None) => {}
                Err(e) => out.extend(self.render_errors(&[e])),
            }
        }
        tick(&mut step, "run");
        ReplOut::Lines(out)
    }

    fn commit_defs(
        &mut self,
        block: &str,
        prepared: &Prepared,
        parsed_part: Option<Vec<std::sync::Arc<A::Spanned<A::Decl>>>>,
        graph_base: Option<A::Module>,
        graph_files: Option<diagnostics::DeclFiles>,
        graph_spans: Option<Vec<(u32, u32)>>,
    ) {
        let part = match prepared.eval_off {
            Some(off) => block.get(..off).unwrap_or("").trim_end(),
            None => block.trim_end(),
        };
        if !part.is_empty() {
            if self.defs.is_empty() {
                self.defs = part.to_string();
            } else {
                self.defs.push('\n');
                self.defs.push_str(part);
            }
            if let Some(mut base) = graph_base {
                let mut decls = base.decls.to_vec();
                decls.retain(|d| match &d.node {
                    A::Decl::Stmt(s) => !matches!(s.node, A::Stmt::Expr(_)),
                    _ => true,
                });
                base.decls = std::sync::Arc::from(decls);
                if let Some(decls) = parsed_part {
                    self.defs_decls = decls;
                }
                self.base_module = Some(std::sync::Arc::new(base));
                self.clear_semantic_caches();
                if let Some(files) = graph_files {
                    self.decl_files = files;
                }
                if let Some(spans) = graph_spans {
                    self.user_spans = spans;
                }
            } else if let Some(decls) = parsed_part {
                let off = prepared.eval_off.map(|o| o as u32);
                let kept: Vec<_> = decls
                    .into_iter()
                    .filter(|d| off.is_none_or(|o| d.span.start < o))
                    .collect();
                self.user_spans
                    .extend(kept.iter().map(|d| (d.span.start, d.span.end)));
                self.defs_decls.extend(kept.iter().cloned());
                if let Some(base) = self.base_module.as_mut() {
                    let base = std::sync::Arc::make_mut(base);
                    let mut decls = base.decls.to_vec();
                    decls.extend(kept);
                    base.decls = std::sync::Arc::from(decls);
                }
            }
        }
    }

    fn directive(&mut self, t: &str) -> Option<ReplOut> {
        match t {
            ":exit" | ":quit" => Some(ReplOut::Exit),
            ":reset" => {
                self.reset_state();
                Some(ReplOut::Lines(vec!["Session reset.".to_string()]))
            }
            ":clear" => {
                self.reset_state();
                Some(ReplOut::Lines(vec!["\x1b[2J\x1b[HSession reset.".to_string()]))
            }
            ":verbose" => {
                self.verbose = !self.verbose;
                let state = if self.verbose { "on" } else { "off" };
                Some(ReplOut::Lines(vec![format!("verbose {state}")]))
            }
            ":stats" => {
                let theme = diagnostics::theme::AuraTheme::active();
                use diagnostics::theme::AuraColor::{Cyan, Muted};
                let num = |n: usize| theme.paint(Cyan, &n.to_string());
                Some(ReplOut::Lines(vec![format!(
                    "{} {} | {} {} | {} {} | {} {}",
                    theme.paint(Muted, "evals"), num(self.stats.evals),
                    theme.paint(Muted, "defined"), num(self.stats.defined),
                    theme.paint(Muted, "swapped"), num(self.stats.swapped),
                    theme.paint(Muted, "errors"), num(self.stats.errors),
                )]))
            }
            ":help" => Some(ReplOut::Lines(help_lines())),
            _ => None,
        }
    }

    fn type_of(&mut self, expr: &str) -> Vec<String> {
        if self.base_module.is_none() {
            match self.parse_base() {
                Ok((m, _, files, spans)) => {
                    self.base_module = Some(std::sync::Arc::new(m));
                    self.decl_files = files;
                    self.user_spans = spans;
                }
                Err(lines) => return lines,
            }
        }
        let snippet = format!("({expr});");
        let expr_module = match frontend::parser::Parser::parse_module_all(&snippet) {
            Ok(m) => m,
            Err(es) => {
                let entry = repl_entry_path();
                self.set_diag_source(&entry, &snippet);
                return self.render_errors(&es);
            }
        };
        let runtime_rejections: Vec<diagnostics::Diagnostic> =
            frontend::security::collect_runtime_imports(&expr_module)
                .iter()
                .map(|r| {
                    frontend::security::runtime_frame_rejection(&r.module, &r.symbol, r.span)
                })
                .collect();
        let mut module = self.working_base_module();
        let new_start = module.decls.len();
        let mut keep_spans: Vec<(u32, u32)> = self.user_spans.clone();
        keep_spans.extend(expr_module.decls.iter().map(|d| (d.span.start, d.span.end)));
        let mut decls = module.decls.to_vec();
        decls.extend(expr_module.decls.iter().cloned());
        module.decls = std::sync::Arc::from(decls);
        let saved = self.saved_session_state();
        match self.prepare(&mut module, new_start, snippet.len(), snippet.len(), TYPE_FN) {
            Ok(_) => {}
            Err(e) => {
                self.restore_session_state(saved);
                return self.render_errors(&[e]);
            }
        }
        let desugar_errs =
            frontend::desugar::desugar_with_files(&mut module, &self.decl_files);
        if !desugar_errs.is_empty() {
            self.restore_session_state(saved);
            return self.render_errors(&desugar_errs);
        }
        let mut sem_errs = Vec::new();
        for d in frontend::semantic::check_with_files(&module, &self.decl_files) {
            if !d.code.is_warning() && is_session_diag(&keep_spans, &d) {
                sem_errs.push(d);
            }
        }
        sem_errs.extend(runtime_rejections);
        if !sem_errs.is_empty() {
            self.restore_session_state(saved);
            return self.render_errors(&sem_errs);
        }
        let lowered = match lir::lower::lower(&module) {
            Ok(l) => l,
            Err(e) => {
                self.restore_session_state(saved);
                return self.render_errors(&[e]);
            }
        };
        self.restore_session_state(saved);
        match lowered.functions.iter().find(|f| &*f.name == TYPE_FN) {
            Some(f) => vec![lir_type_name(&f.ret)],
            None => vec!["unknown".to_string()],
        }
    }

    fn getter_decl(&self, getter: &str, init: A::Expr) -> A::Spanned<A::Decl> {
        let body = A::Block {
            attrs: Vec::new(),
            stmts: vec![spanned(A::Stmt::Return(Some(spanned(init))))],
        };
        spanned(A::Decl::Fn(A::FnDecl {
            access: A::Access::Internal,
            name: getter.into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: None,
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(body),
            attrs: Vec::new(),
            docs: A::empty_docs(),
        }))
    }

    fn eval_decl(&self, body: A::Block, name: &str) -> A::Spanned<A::Decl> {
        spanned(A::Decl::Fn(A::FnDecl {
            access: A::Access::Internal,
            name: name.into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: None,
            throws: false,
            is_unsafe: false,
            is_async: false,
            is_static: false,
            is_test: false,
            is_bench: false,
            is_macro: false,
            body: A::FnBody::Block(body),
            attrs: Vec::new(),
            docs: A::empty_docs(),
        }))
    }

    fn prepare(
        &mut self,
        module: &mut A::Module,
        new_start: usize,
        block_len: usize,
        candidate_len: usize,
        eval_name: &str,
    ) -> Result<Prepared, diagnostics::Diagnostic> {
        let mut eval_taken = false;
        let mut eval_off = None;
        let mut synthesized: BTreeMap<String, std::sync::Arc<A::Spanned<A::Decl>>> = BTreeMap::new();
        let mut keep: Vec<std::sync::Arc<A::Spanned<A::Decl>>> = Vec::new();
        let mut user_fns: Vec<String> = Vec::new();
        let mut user_classes: Vec<String> = Vec::new();
        let mut snap_fns: Vec<String> = Vec::new();
        let mut snap_idx: usize = 0;
        let block_off = candidate_len - block_len;
        let taken = module.decls.to_vec();
        for (idx, decl) in taken.into_iter().enumerate() {
            let is_new = idx >= new_start;
            match &decl.node {
                A::Decl::Stmt(s) => {
                    match &s.node {
                        A::Stmt::Var { name, value, .. } => {
                            if is_new && self.fns.contains_key(&**name) {
                                return Err(err(format!("`{name}` is already a function; rename or :reset")));
                            }
                            let getter = format!("__repl_g_{name}");
                            synthesized.insert(getter.clone(), std::sync::Arc::new(self.getter_decl(&getter, value.node.clone())));
                            self.globals
                                .entry(name.to_string())
                                .or_insert(GlobalInfo { getter, init: None })
                                .init = Some(value.node.clone());
                        }
                        A::Stmt::Assign { target, op, value } => {
                            let tspan = target.span;
                            if let A::Expr::Ident(name) = &target.node {
                                let getter = match self.globals.get(&**name) {
                                    Some(info) => info.getter.clone(),
                                    None => {
                                        let g = format!("__repl_g_{name}");
                                        match synthesized.get(&g) {
                                            Some(_) => g,
                                            None => {
                                                return Err(err(format!(
                                                    "unknown name `{name}`; bind it with `let` first"
                                                )));
                                            }
                                        }
                                    }
                                };
                                let old_init = match self.globals.get(&**name) {
                                    Some(info) => info.init.clone(),
                                    None => None,
                                }
                                .or_else(|| snap_init_from(&synthesized, &getter));
                                let new_init = match *op {
                                    A::AssignOp::Eq => value.node.clone(),
                                    _ => {
                                        let bin = match *op {
                                            A::AssignOp::PlusEq => A::BinOp::Add,
                                            A::AssignOp::MinusEq => A::BinOp::Sub,
                                            A::AssignOp::StarEq => A::BinOp::Mul,
                                            A::AssignOp::SlashEq => A::BinOp::Div,
                                            _ => A::BinOp::Mod,
                                        };
                                        let old = match old_init {
                                            Some(e) => e,
                                            None => {
                                                return Err(err(format!(
                                                    "cannot compound-assign `{name}` before its value is known"
                                                )));
                                            }
                                        };
                                        let snap = format!("{getter}_snap_{snap_idx}");
                                        snap_idx += 1;
                                        synthesized.insert(snap.clone(), std::sync::Arc::new(self.getter_decl(&snap, old)));
                                        snap_fns.push(snap.clone());
                                        compound_assign(&snap, tspan, bin, value.clone())
                                    }
                                };
                                synthesized.insert(getter.clone(), std::sync::Arc::new(self.getter_decl(&getter, new_init.clone())));
                                if let Some(info) = self.globals.get_mut(&**name) {
                                    info.init = Some(new_init);
                                } else {
                                    self.globals.insert(name.to_string(), GlobalInfo { getter, init: Some(new_init) });
                                }
                            } else {
                                return Err(err("only plain variables can be assigned at the top level".to_string()));
                            }
                        }
                        A::Stmt::Expr(e) => {
                            if !is_new {
                                continue;
                            }
                            if eval_taken {
                                return Err(err("only the trailing expression evaluates; split inputs across lines".to_string()));
                            }
                            eval_taken = true;
                            eval_off = e.span.start.checked_sub(block_off as u32).map(|o| o as usize);
                            let body = A::Block {
                                attrs: Vec::new(),
                                stmts: vec![spanned(A::Stmt::Return(Some(spanned(e.node.clone()))))],
                            };
                            keep.push(std::sync::Arc::new(self.eval_decl(body, eval_name)));
                        }
                        other => {
                            let kind = stmt_kind_name(&other);
                            return Err(err(format!(
                                "`{kind}` is not allowed at the top level; use let, assignment, or an expression"
                            )));
                        }
                    }
                }
                A::Decl::Fn(f) => {
                    if is_new && self.globals.contains_key(&*f.name) {
                        return Err(err(format!("`{}` is already a variable; rename or :reset", f.name)));
                    }
                    if is_new {
                        user_fns.push(f.name.to_string());
                    }
                    keep.push(decl.clone());
                }
                other => {
                    if is_new {
                        match &other {
                            A::Decl::Class { name, .. } | A::Decl::Struct { name, .. } => {
                                user_classes.push(name.to_string());
                            }
                            _ => {}
                        }
                    }
                    keep.push(decl.clone());
                }
            }
        }
        let mut ast_fns = user_fns;
        ast_fns.extend(snap_fns);
        for (_, d) in &synthesized {
            if let A::Decl::Fn(f) = &d.node {
                if !ast_fns.iter().any(|n| n == &*f.name) {
                    ast_fns.push(f.name.to_string());
                }
            }
        }
        for (_, d) in synthesized {
            keep.push(d);
        }
        module.decls = std::sync::Arc::from(keep);
        self.rewrite_all(module);
        for c in user_classes {
            ast_fns.push(format!("{c}.*"));
        }
        Ok(Prepared { has_eval: eval_taken, eval_off, ast_fns })
    }

    fn rewrite_all(&mut self, module: &mut A::Module) {
        struct Scan<'x> {
            globals: &'x BTreeMap<String, GlobalInfo>,
            bound: Vec<BTreeSet<String>>,
            hit: bool,
        }
        impl Scan<'_> {
            fn is_bound(&self, name: &str) -> bool {
                self.bound.iter().any(|s| s.contains(name))
            }
            fn bind_here(&mut self, name: &str) {
                if let Some(top) = self.bound.last_mut() {
                    top.insert(name.to_string());
                }
            }
            fn scan_decl(&mut self, decl: &A::Decl) {
                match decl {
                    A::Decl::Fn(f) => self.scan_fn_body(&f.params, &f.body),
                    A::Decl::Class { members, .. }
                    | A::Decl::Struct { members, .. }
                    | A::Decl::Trait { members, .. }
                    | A::Decl::Interface { members, .. } => {
                        for m in members {
                            if self.hit {
                                return;
                            }
                            if let A::ClassMember::Method(f) = &m.node {
                                self.scan_fn_body(&f.params, &f.body);
                            }
                        }
                    }
                    _ => {}
                }
            }
            fn scan_block(&mut self, b: &A::Block) {
                if self.hit {
                    return;
                }
                self.bound.push(BTreeSet::new());
                for s in &b.stmts {
                    self.scan_stmt(s);
                    if self.hit {
                        return;
                    }
                }
                self.bound.pop();
            }
            fn scan_stmt(&mut self, s: &A::Spanned<A::Stmt>) {
                if self.hit {
                    return;
                }
                match &s.node {
                    A::Stmt::Var { value, name, .. } => {
                        self.scan_expr(value);
                        self.bind_here(name);
                    }
                    A::Stmt::DestructureTuple { names, value, .. } => {
                        self.scan_expr(value);
                        for n in names {
                            self.bind_here(n);
                        }
                    }
                    A::Stmt::DestructureRecord { fields, rest, value } => {
                        self.scan_expr(value);
                        for (_, n) in fields {
                            self.bind_here(n);
                        }
                        if let Some(r) = rest {
                            self.bind_here(r);
                        }
                    }
                    A::Stmt::DestructureArray { names, rest, value } => {
                        self.scan_expr(value);
                        for n in names {
                            self.bind_here(n);
                        }
                        if let Some(r) = rest {
                            self.bind_here(r);
                        }
                    }
                    A::Stmt::Assign { target, value, .. } => {
                        self.scan_expr(target);
                        self.scan_expr(value);
                    }
                    A::Stmt::Expr(e) | A::Stmt::Return(Some(e)) | A::Stmt::Assert(e) | A::Stmt::Throw(Some(e)) => {
                        self.scan_expr(e);
                    }
                    A::Stmt::If { cond, then, otherwise } => {
                        let is_let = matches!(cond, A::IfCond::Let { .. });
                        match cond {
                            A::IfCond::Expr(e) => self.scan_expr(e),
                            A::IfCond::Let { name, value } => {
                                self.scan_expr(value);
                                self.bound.push(BTreeSet::from([name.to_string()]));
                                self.scan_block(then);
                                self.bound.pop();
                            }
                        }
                        if !is_let {
                            self.scan_block(then);
                        }
                        if let Some(e) = otherwise {
                            match e {
                                A::Else::Block(b) => self.scan_block(b),
                                A::Else::If(s) => self.scan_stmt(s),
                            }
                        }
                    }
                    A::Stmt::For { binding, iter, body } => {
                        self.scan_expr(iter);
                        let mut names = BTreeSet::new();
                        match binding {
                            A::ForBinding::One(n) => {
                                names.insert(n.to_string());
                            }
                            A::ForBinding::Many(ns) => {
                                names.extend(ns.iter().map(|n| n.to_string()));
                            }
                        }
                        self.bound.push(names);
                        self.scan_block(body);
                        self.bound.pop();
                    }
                    A::Stmt::While { cond, body } | A::Stmt::DoWhile { cond, body } => {
                        self.scan_expr(cond);
                        self.scan_block(body);
                    }
                    A::Stmt::Switch { scrutinee, cases, default } => {
                        self.scan_expr(scrutinee);
                        for c in cases {
                            if self.hit {
                                return;
                            }
                            self.scan_pattern(&c.pattern);
                            if let Some(g) = &c.guard {
                                self.scan_expr(g);
                            }
                            self.bound.push(BTreeSet::new());
                            for st in &c.body {
                                self.scan_stmt(st);
                            }
                            self.bound.pop();
                        }
                        if let Some(d) = default {
                            self.bound.push(BTreeSet::new());
                            for st in d {
                                self.scan_stmt(st);
                            }
                            self.bound.pop();
                        }
                    }
                    A::Stmt::Guard { name, value, otherwise } => {
                        self.scan_expr(value);
                        self.bind_here(name);
                        self.scan_block(otherwise);
                    }
                    A::Stmt::Try { body, catch, finally } => {
                        self.scan_block(body);
                        if let Some((n, b)) = catch {
                            self.bound.push(BTreeSet::from([n.to_string()]));
                            self.scan_block(b);
                            self.bound.pop();
                        }
                        if let Some(f) = finally {
                            self.scan_block(f);
                        }
                    }
                    A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) => self.scan_block(b),
                    A::Stmt::ArenaBlock { arena, body } => {
                        self.scan_expr(arena);
                        self.scan_block(body);
                    }
                    _ => {}
                }
            }
            fn scan_pattern(&mut self, p: &A::Pattern) {
                if self.hit {
                    return;
                }
                match p {
                    A::Pattern::Literal(e) => self.scan_expr(e),
                    A::Pattern::Range { lo, hi, .. } => {
                        self.scan_expr(lo);
                        self.scan_expr(hi);
                    }
                    A::Pattern::Enum { args, .. } => {
                        for a in args {
                            self.scan_pattern(a);
                        }
                    }
                    _ => {}
                }
            }
            fn scan_fn_body(&mut self, params: &[A::Param], body: &A::FnBody) {
                if self.hit {
                    return;
                }
                let names: BTreeSet<String> = params.iter().map(|p| p.name.to_string()).collect();
                self.bound.push(names);
                match body {
                    A::FnBody::Block(b) => self.scan_block(b),
                    A::FnBody::Expr(e) => self.scan_expr(e),
                }
                self.bound.pop();
            }
            fn scan_args(&mut self, args: &[A::CallArg]) {
                for a in args {
                    self.scan_expr(&a.value);
                    if self.hit {
                        return;
                    }
                }
            }
            fn scan_expr(&mut self, e: &A::Spanned<A::Expr>) {
                if self.hit {
                    return;
                }
                if let A::Expr::Ident(name) = &e.node {
                    if let Some(_info) = self.globals.get(&**name) {
                        if !self.is_bound(name) {
                            self.hit = true;
                            return;
                        }
                    } else {
                        return;
                    }
                }
                match &e.node {
                    A::Expr::Binary { lhs, rhs, .. } => {
                        self.scan_expr(lhs);
                        self.scan_expr(rhs);
                    }
                    A::Expr::Unary { rhs, .. } | A::Expr::Await(rhs) | A::Expr::Propagate(rhs) => {
                        self.scan_expr(rhs);
                    }
                    A::Expr::Ternary { cond, then, otherwise } => {
                        self.scan_expr(cond);
                        self.scan_expr(then);
                        self.scan_expr(otherwise);
                    }
                    A::Expr::Coalesce { lhs, rhs } => {
                        self.scan_expr(lhs);
                        self.scan_expr(rhs);
                    }
                    A::Expr::OptChain { base, .. } => self.scan_expr(base),
                    A::Expr::OptCall { base, args, .. } => {
                        self.scan_expr(base);
                        self.scan_args(args);
                    }
                    A::Expr::Range { lo, hi, .. } => {
                        self.scan_expr(lo);
                        self.scan_expr(hi);
                    }
                    A::Expr::Call { callee, args, trailing, .. } => {
                        self.scan_expr(callee);
                        self.scan_args(args);
                        if let Some(b) = trailing {
                            self.scan_block(b);
                        }
                    }
                    A::Expr::New { args, .. } => self.scan_args(args),
                    A::Expr::Index { base, index } => {
                        self.scan_expr(base);
                        self.scan_expr(index);
                    }
                    A::Expr::Member { base, .. } | A::Expr::TupleGet { base, .. } => self.scan_expr(base),
                    A::Expr::Cast { expr, .. } | A::Expr::Is { base: expr, .. } => self.scan_expr(expr),
                    A::Expr::Macro { args, .. } => {
                        for a in args {
                            self.scan_expr(a);
                        }
                    }
                    A::Expr::Closure { params, body, .. } => self.scan_fn_body(params, body),
                    A::Expr::UnsafeBlock(b) => self.scan_block(b),
                    A::Expr::Tuple(es) => {
                        for x in es {
                            self.scan_expr(x);
                        }
                    }
                    A::Expr::Bytes(_) => {}
                    A::Expr::Array(elems) => {
                        for el in elems {
                            self.scan_expr(&el.expr);
                        }
                    }
                    A::Expr::Record(fs) => {
                        for e in fs {
                            self.scan_expr(e.value());
                        }
                    }
                    A::Expr::MapLiteral(fs) => {
                        for e in fs {
                            self.scan_expr(e.value());
                        }
                    }
                    A::Expr::Interp(parts) => {
                        for p in parts {
                            if let A::InterpPart::Expr(x) = p {
                                self.scan_expr(x);
                            }
                        }
                    }
                    A::Expr::Switch { scrutinee, cases, default } => {
                        self.scan_expr(scrutinee);
                        for c in cases {
                            if self.hit {
                                return;
                            }
                            self.scan_pattern(&c.pattern);
                            if let Some(g) = &c.guard {
                                self.scan_expr(g);
                            }
                            match &c.body {
                                A::SwitchExprBody::Expr(x) => self.scan_expr(x),
                                A::SwitchExprBody::Block(b) => self.scan_block(b),
                            }
                        }
                        if let Some(d) = default {
                            match d {
                                A::SwitchExprBody::Expr(x) => self.scan_expr(x),
                                A::SwitchExprBody::Block(b) => self.scan_block(b),
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        fn decl_hit_repl(decl: &A::Decl, globals: &BTreeMap<String, GlobalInfo>) -> bool {
            let mut scan = Scan { globals, bound: vec![BTreeSet::new()], hit: false };
            scan.scan_decl(decl);
            scan.hit
        }
        let mut rw = Rewriter { globals: &self.globals, bound: vec![BTreeSet::new()] };
        for decl in std::sync::Arc::make_mut(&mut module.decls).iter_mut() {
            if !matches!(
                &decl.node,
                A::Decl::Fn(_)
                    | A::Decl::Class { .. }
                    | A::Decl::Struct { .. }
                    | A::Decl::Trait { .. }
                    | A::Decl::Interface { .. }
            ) {
                continue;
            }
            if std::sync::Arc::strong_count(decl) == 1 || decl_hit_repl(&decl.node, &self.globals) {
                let decl = std::sync::Arc::make_mut(decl);
                match &mut decl.node {
                    A::Decl::Fn(f) => {
                        rw.rewrite_fn_body(&f.params, &mut f.body);
                    }
                    A::Decl::Class { members, .. }
                    | A::Decl::Struct { members, .. }
                    | A::Decl::Trait { members, .. }
                    | A::Decl::Interface { members, .. } => {
                        for m in members {
                            if let A::ClassMember::Method(f) = &mut m.node {
                                rw.rewrite_fn_body(&f.params, &mut f.body);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn resolve_lir(lowered: &lir::instr::Module, ast: &str) -> Option<String> {
        if ast.ends_with(".*") {
            return None;
        }
        if lowered.functions.iter().any(|f| &*f.name == ast) {
            return Some(ast.to_string());
        }
        let suffix = format!(".{ast}");
        let mut hit = None;
        for f in &lowered.functions {
            if f.name.ends_with(&suffix) {
                if hit.is_some() {
                    return None;
                }
                hit = Some(f.name.to_string());
            }
        }
        hit
    }

    fn sync(
        &mut self,
        lowered: &lir::instr::Module,
        ast_fns: &[String],
        module: &A::Module,
    ) -> Result<Vec<String>, diagnostics::Diagnostic> {
        let mut lines = Vec::new();
        if self.jit.is_none() {
            let jit = Jit::compile_hot_reserve(lowered, SPARE_SLOTS).map_err(|e| e)?;
            self.jit = Some(jit);
        }
        let jit = match self.jit.as_mut() {
            Some(j) => j,
            None => return Err(err("no jit session".to_string())),
        };
        for ast in ast_fns {
            if ast.ends_with(".*") {
                continue;
            }
            let lir = match Self::resolve_lir(lowered, ast) {
                Some(n) => n,
                None => return Err(err(format!("cannot map `{ast}` to compiled code; :reset and retry"))),
            };
            let body = fn_body_key(module, ast);
            match jit.slot_of(&lir) {
                None => {
                    jit.define_new_function(&lir, lowered).map_err(|e| e)?;
                    self.stats.defined += 1;
                    if self.verbose || !is_stdlib_fn(ast) {
                        lines.push(describe_define(ast));
                    }
                }
                Some(slot) => {
                    let changed = match self.fns.get(ast) {
                        Some(rec) => rec.body != body,
                        None => true,
                    };
                    if changed {
                        match jit.hot_swap_function(slot, lowered) {
                            Ok(()) => {
                                self.stats.swapped += 1;
                                if self.verbose || !is_stdlib_fn(ast) {
                                    lines.push(describe_update(ast));
                                }
                            }
                            Err(e) => {
                                return Err(err(format!(
                                    "cannot redefine `{ast}` ({e:?}); :reset to change its signature"
                                )));
                            }
                        }
                    }
                }
            }
        }
        Ok(lines)
    }

    fn refresh_records(&mut self, module: &A::Module, ast_fns: &[String]) {
        for ast in ast_fns {
            if ast.ends_with(".*") {
                for decl in module.decls.iter() {
                    let (name, members) = match &decl.node {
                        A::Decl::Class { name, members, .. } | A::Decl::Struct { name, members, .. } => (name, members),
                        _ => continue,
                    };
                    if format!("{name}.*") != *ast {
                        continue;
                    }
                    for m in members {
                        if let A::ClassMember::Method(f) = &m.node {
                            let key = format!("{name}.{}", f.name);
                            self.fns.insert(
                                key,
                                FnRecord { sig: sig_key_of(f), body: body_fingerprint(&f.body) },
                            );
                        }
                    }
                }
                continue;
            }
            for decl in module.decls.iter() {
                if let A::Decl::Fn(f) = &decl.node {
                    if &*f.name == ast.as_str() {
                        let rec =
                            self.fns.entry(ast.clone()).or_insert(FnRecord { sig: String::new(), body: 0 });
                        rec.sig = sig_key_of(f);
                        rec.body = body_fingerprint(&f.body);
                    }
                }
            }
        }
    }

    fn run_eval(&mut self, lowered: &lir::instr::Module) -> Result<Option<String>, diagnostics::Diagnostic> {
        let jit = self.jit.as_mut().ok_or_else(|| err("no jit session".to_string()))?;
        match jit.slot_of(EVAL_FN) {
            None => {
                jit.define_new_function(EVAL_FN, lowered).map_err(|e| e)?;
            }
            Some(slot) => {
                jit.hot_swap_function(slot, lowered).map_err(|e| e)?;
            }
        }
        let ret = lowered
            .functions
            .iter()
            .find(|f| &*f.name == EVAL_FN)
            .map(|f| f.ret.clone())
            .unwrap_or(lir::instr::LirType::Void);
        let bits = jit.call(EVAL_FN, &[]).map_err(|e| e)? as u64;
        Ok(format_bits(&ret, bits))
    }
}

fn describe_define(ast: &str) -> String {
    match ast.strip_prefix("__repl_g_") {
        Some(v) if !v.contains("_snap_") => format!("defined variable {v}"),
        _ => format!("defined function {ast}"),
    }
}

fn describe_update(ast: &str) -> String {
    match ast.strip_prefix("__repl_g_") {
        Some(v) if !v.contains("_snap_") => format!("updated variable {v}"),
        _ => format!("updated function {ast}"),
    }
}

fn fn_body_key(module: &A::Module, ast: &str) -> u64 {
    for decl in module.decls.iter() {
        if let A::Decl::Fn(f) = &decl.node {
            if &*f.name == ast {
                return body_fingerprint(&f.body);
            }
        }
    }
    0
}

fn is_stdlib_fn(ast: &str) -> bool {
    ast.starts_with("std.")
}

fn is_opaque_value(text: &str) -> bool {
    text.starts_with('<') && text.ends_with('>')
}

fn help_lines() -> Vec<String> {
    let theme = diagnostics::theme::AuraTheme::active();
    use diagnostics::theme::AuraColor::{Cyan, Muted, Purple};
    let cmd = |text: &str| theme.paint(Cyan, text);
    let desc = |text: &str| theme.paint(Muted, text);
    vec![
        theme.paint(Purple, "commands"),
        format!("  {}   {}", cmd(":exit, :quit"), desc("leave the session")),
        format!("  {}         {}", cmd(":reset"), desc("drop all definitions")),
        format!("  {}         {}", cmd(":clear"), desc("clear screen and reset")),
        format!("  {}   {}", cmd(":type <expr>"), desc("show the static type")),
        format!("  {}         {}", cmd(":stats"), desc("show session counters")),
        format!("  {}       {}", cmd(":verbose"), desc("toggle internal swap messages")),
    ]
}

fn result_line(text: &str) -> String {
    let theme = diagnostics::theme::AuraTheme::active();
    format!("{} {}", theme.paint(diagnostics::theme::AuraColor::Green, "=>"), text)
}

fn format_bits(ret: &lir::instr::LirType, bits: u64) -> Option<String> {
    match ret {
        lir::instr::LirType::I64 => Some((bits as i64).to_string()),
        lir::instr::LirType::F64(_) => Some(format!("{}", f64::from_bits(bits))),
        lir::instr::LirType::Bool => Some(if bits == 0 { "false".to_string() } else { "true".to_string() }),
        lir::instr::LirType::Str => {
            let s = runtime::native::native_str(bits as *const u8);
            Some(format!("{s:?}"))
        }
        lir::instr::LirType::Any => format_any(bits),
        lir::instr::LirType::Null | lir::instr::LirType::Void => None,
        lir::instr::LirType::Array(_) => Some("<array>".to_string()),
        lir::instr::LirType::Obj(n) => Some(format!("<{n}>")),
        lir::instr::LirType::Closure => Some("<closure>".to_string()),
        lir::instr::LirType::Tuple(_) => Some("<tuple>".to_string()),
        lir::instr::LirType::Enum(_) => Some("<enum>".to_string()),
        _ => Some("<value>".to_string()),
    }
}

fn format_any(bits: u64) -> Option<String> {
    unsafe {
        match runtime::native::rnx_any_tag(bits) as u32 {
            runtime::native::TAG_INT => Some((runtime::native::rnx_any_unbox(bits) as i64).to_string()),
            runtime::native::TAG_BOOL => Some(if runtime::native::rnx_any_unbox(bits) == 0 {
                "false".to_string()
            } else {
                "true".to_string()
            }),
            runtime::native::TAG_FLOAT => Some(format!("{}", f64::from_bits(runtime::native::rnx_any_unbox(bits)))),
            runtime::native::TAG_STR => {
                let s = runtime::native::native_str(runtime::native::rnx_any_unbox(bits) as *const u8);
                Some(format!("{s:?}"))
            }
            runtime::native::TAG_NULL => None,
            _ => Some("<value>".to_string()),
        }
    }
}

fn snap_init_from(synthesized: &BTreeMap<String, std::sync::Arc<A::Spanned<A::Decl>>>, getter: &str) -> Option<A::Expr> {
    match &synthesized.get(getter)?.node {
        A::Decl::Fn(f) => match &f.body {
            A::FnBody::Block(b) => match b.stmts.first().map(|s| &s.node) {
                Some(A::Stmt::Return(Some(e))) => Some(e.node.clone()),
                _ => None,
            },
            A::FnBody::Expr(e) => Some(e.node.clone()),
        },
        _ => None,
    }
}

fn compound_assign(getter: &str, tspan: Span, op: A::BinOp, value: A::Spanned<A::Expr>) -> A::Expr {
    let vspan = value.span;
    A::Expr::Binary {
        op,
        lhs: Box::new(A::Spanned {
            node: A::Expr::Call {
                callee: Box::new(A::Spanned { node: A::Expr::Ident(getter.into()), span: tspan }),
                type_args: Vec::new(),
                args: Vec::new(),
                trailing: None,
            },
            span: tspan,
        }),
        rhs: Box::new(A::Spanned { node: value.node, span: vspan }),
    }
}

fn stmt_kind_name(s: &A::Stmt) -> &'static str {
    match s {
        A::Stmt::Var { .. } => "let",
        A::Stmt::Assign { .. } => "assignment",
        A::Stmt::Expr(_) => "expression",
        A::Stmt::If { .. } => "if",
        A::Stmt::For { .. } => "for",
        A::Stmt::While { .. } => "while",
        A::Stmt::DoWhile { .. } => "do-while",
        A::Stmt::Switch { .. } => "switch",
        A::Stmt::Return(_) => "return",
        _ => "statement",
    }
}

fn lir_type_name(t: &lir::instr::LirType) -> String {
    match t {
        lir::instr::LirType::I64 => "Int".to_string(),
        lir::instr::LirType::F64(_) => "Float".to_string(),
        lir::instr::LirType::Bool => "Bool".to_string(),
        lir::instr::LirType::Str => "String".to_string(),
        lir::instr::LirType::Null | lir::instr::LirType::Void => "void".to_string(),
        lir::instr::LirType::Any => "Any".to_string(),
        other => format!("{other:?}"),
    }
}

impl Default for ReplSession {
    fn default() -> Self {
        Self::new()
    }
}

const PROMPT_GLYPH: &str = "❯";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EvalOutcome {
    Success,
    Failure,
}

fn prompt_color(outcome: Option<EvalOutcome>) -> diagnostics::theme::AuraColor {
    use diagnostics::theme::AuraColor::{Green, Muted, Red};
    match outcome {
        None => Muted,
        Some(EvalOutcome::Success) => Green,
        Some(EvalOutcome::Failure) => Red,
    }
}

fn prompt_for(theme: diagnostics::theme::AuraTheme, outcome: Option<EvalOutcome>) -> String {
    format!("{} ", theme.paint(prompt_color(outcome), PROMPT_GLYPH))
}

pub fn run_interactive() {
    frontend::fetch::suppress_local_override_warnings(true);
    let theme = diagnostics::theme::AuraTheme::active();
    println!(
        "{} {}  {}",
        theme.paint(diagnostics::theme::AuraColor::Purple, "rnx"),
        env!("CARGO_PKG_VERSION"),
        theme.paint(
            diagnostics::theme::AuraColor::Muted,
            &format!("(JIT, {})", std::env::consts::ARCH)
        )
    );
    println!(
        "{}",
        theme.paint(
            diagnostics::theme::AuraColor::Muted,
            ":help for commands, :exit to quit."
        )
    );
    println!();
    let mut editor = match rustyline::DefaultEditor::new() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("rnx: line editor unavailable: {e}");
            std::process::exit(1);
        }
    };
    let mut session = ReplSession::new();
    let mut pending = String::new();
    let mut last_outcome = None;
    loop {
        let prompt = if pending.is_empty() {
            prompt_for(theme, last_outcome)
        } else {
            "... ".to_string()
        };
        match editor.readline(&prompt) {
            Ok(line) => {
                let _ = editor.add_history_entry(line.as_str());
                if !pending.is_empty() {
                    pending.push('\n');
                }
                pending.push_str(&line);
                if needs_more(&pending) {
                    continue;
                }
                let block = std::mem::take(&mut pending);
                let evals_before = session.stats.evals;
                let errors_before = session.stats.errors;
                let out = session.eval(&block);
                if session.stats.evals > evals_before {
                    last_outcome = Some(if session.stats.errors > errors_before {
                        EvalOutcome::Failure
                    } else {
                        EvalOutcome::Success
                    });
                }
                match out {
                    ReplOut::Exit => break,
                    ReplOut::Lines(lines) => {
                        for l in lines {
                            println!("{l}");
                        }
                        println!();
                    }
                }
            }
            Err(rustyline::error::ReadlineError::Interrupted) => {
                pending.clear();
                println!();
            }
            Err(rustyline::error::ReadlineError::Eof) => break,
            Err(e) => {
                eprintln!("rnx: input error: {e}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dirs() -> Vec<String> {
        let prefix = format!("rnx-repl-{}-", std::process::id());
        let temp = std::env::temp_dir();
        let entries = std::fs::read_dir(&temp).unwrap_or_else(|e| panic!("{}: {e}", temp.display()));
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&prefix))
            .collect();
        names.sort();
        names
    }

    fn lines_of(session: &mut ReplSession, input: &str) -> Vec<String> {
        match session.eval(input) {
            ReplOut::Lines(lines) => lines,
            ReplOut::Exit => panic!("unexpected exit for {input:?}"),
        }
    }

    #[test]
    fn prompt_color_follows_last_evaluation_outcome() {
        use diagnostics::theme::AuraColor::{Green, Muted, Red};
        assert_eq!(prompt_color(None), Muted);
        assert_eq!(prompt_color(Some(EvalOutcome::Success)), Green);
        assert_eq!(prompt_color(Some(EvalOutcome::Failure)), Red);

        let theme = diagnostics::theme::AuraTheme { enabled: true, truecolor: true };
        assert_eq!(prompt_for(theme, None), "\x1b[38;2;109;109;109m❯\x1b[0m ");
        assert_eq!(
            prompt_for(theme, Some(EvalOutcome::Success)),
            "\x1b[38;2;97;255;202m❯\x1b[0m "
        );
        assert_eq!(
            prompt_for(theme, Some(EvalOutcome::Failure)),
            "\x1b[38;2;255;103;103m❯\x1b[0m "
        );
        assert_eq!(
            prompt_for(diagnostics::theme::AuraTheme::plain(), Some(EvalOutcome::Failure)),
            "❯ "
        );
    }

    // A single test: eval never creates a scratch directory, so tests
    // running in parallel would only ever count a stray directory left
    // by another process. The import eval below is the path that used
    // to write one per session.
    #[test]
    fn no_scratch_dirs_created_during_session() {
        let mut s = ReplSession::new();
        assert!(scratch_dirs().is_empty(), "stray before: {:?}", scratch_dirs());

        // ModuleGraph::build rejects the source.
        let out = lines_of(&mut s, "let bad = {");
        assert!(!out.is_empty(), "diagnostic expected");

        // ModuleGraph::build rejects the import.
        let out = lines_of(&mut s, "import { missing } from \"./nope\";");
        assert!(!out.is_empty(), "diagnostic expected");

        // A clean parse confirms user definitions but hides stdlib swaps;
        // :verbose restores the per-function messages for debugging.
        let out = lines_of(&mut s, "let a = 2;");
        assert!(out.iter().any(|l| l.contains("variable a")), "{out:?}");
        assert!(out.iter().all(|l| !l.contains("std.")), "stdlib swaps must stay hidden: {out:?}");
        s.verbose = true;
        let out = lines_of(&mut s, "let b = 3;");
        assert!(out.iter().any(|l| l.contains("variable b")), "{out:?}");
        s.verbose = false;

        let out = lines_of(&mut s, "a + 4");
        assert!(out.iter().any(|l| l.contains("6")), "{out:?}");
        let out = lines_of(&mut s, ":type a");
        assert!(!out.is_empty(), "type line expected");
        let out = lines_of(&mut s, ":stats");
        assert!(out.iter().any(|l| l.contains("evals")), "{out:?}");

        let out = lines_of(&mut s, ":reset");
        assert!(out.iter().any(|l| l.contains("reset")), "{out:?}");
        let out = lines_of(
            &mut s,
            "import { Date } from \"@std/time\"\nclass Probe { let n: Int = 3 }",
        );
        assert!(!out.iter().any(|l| l.contains("E108") || l.contains("unknown")), "{out:?}");
        let out = lines_of(&mut s, "let p = new Probe()");
        assert!(out.iter().any(|l| l.contains("variable p")), "{out:?}");
        let out = lines_of(&mut s, "let q = new Probe()");
        assert!(out.iter().any(|l| l.contains("variable q")), "{out:?}");

        let out = lines_of(&mut s, "let bad = nope");
        assert!(!out.is_empty(), "diagnostic expected");
        let out = lines_of(&mut s, "let r = new Probe()");
        assert!(out.iter().any(|l| l.contains("variable r")), "{out:?}");
        let out = lines_of(&mut s, "bad");
        assert!(out.iter().any(|l| l.contains("unknown") || l.contains("undefined")), "{out:?}");

        assert!(scratch_dirs().is_empty(), "no scratch dir during session: {:?}", scratch_dirs());
        drop(s);
        assert!(scratch_dirs().is_empty(), "stray after drop: {:?}", scratch_dirs());
    }

    fn fn_body_of(source: &str) -> A::FnBody {
        let module = frontend::parser::Parser::parse_module_all(source).unwrap();
        match &module.decls[0].node {
            A::Decl::Fn(f) => f.body.clone(),
            other => panic!("expected fn decl, got {other:?}"),
        }
    }

    #[test]
    fn body_fingerprint_matches_for_identical_bodies() {
        let a = fn_body_of("fn f(x: Int): Int { return x + 1; }");
        let b = fn_body_of("fn f(x: Int): Int { return x + 1; }");
        assert_eq!(body_fingerprint(&a), body_fingerprint(&b));
    }

    #[test]
    fn body_fingerprint_differs_for_changed_bodies() {
        let a = fn_body_of("fn f(x: Int): Int { return x + 1; }");
        let b = fn_body_of("fn f(x: Int): Int { return x + 2; }");
        assert_ne!(body_fingerprint(&a), body_fingerprint(&b));
    }

    fn snap_names(s: &ReplSession) -> Vec<String> {
        s.fns.keys().filter(|k| k.contains("_snap_")).cloned().collect()
    }

    #[test]
    fn compound_assign_snap_names_stable_across_evals() {
        let mut s = ReplSession::new();
        lines_of(&mut s, "let x = 10;");
        lines_of(&mut s, "x += 5;");
        let out = lines_of(&mut s, "x");
        assert!(out.iter().any(|l| l.contains("15")), "{out:?}");
        assert_eq!(snap_names(&s), vec!["__repl_g_x_snap_0"]);
        let snap0_body = s.fns["__repl_g_x_snap_0"].body;
        let getter_body = s.fns["__repl_g_x"].body;
        let swapped = s.stats.swapped;

        lines_of(&mut s, "let y = 1;");
        lines_of(&mut s, ":type x");
        let out = lines_of(&mut s, "x + y");
        assert!(out.iter().any(|l| l.contains("16")), "{out:?}");
        assert_eq!(snap_names(&s), vec!["__repl_g_x_snap_0"]);
        assert_eq!(s.fns["__repl_g_x_snap_0"].body, snap0_body);
        assert_eq!(s.fns["__repl_g_x"].body, getter_body);
        assert_eq!(s.stats.swapped, swapped);

        lines_of(&mut s, "x *= 2;");
        let out = lines_of(&mut s, "x");
        assert!(out.iter().any(|l| l.contains("30")), "{out:?}");
        assert_eq!(snap_names(&s), vec!["__repl_g_x_snap_0", "__repl_g_x_snap_1"]);
        assert_eq!(s.fns["__repl_g_x_snap_0"].body, snap0_body);
        assert_ne!(s.fns["__repl_g_x"].body, getter_body);

        lines_of(&mut s, "x += 1;\nx *= 3;");
        let out = lines_of(&mut s, "x");
        assert!(out.iter().any(|l| l.contains("93")), "{out:?}");
        assert_eq!(
            snap_names(&s),
            vec![
                "__repl_g_x_snap_0",
                "__repl_g_x_snap_1",
                "__repl_g_x_snap_2",
                "__repl_g_x_snap_3",
            ]
        );
        assert_eq!(s.fns["__repl_g_x_snap_0"].body, snap0_body);

        let bodies: Vec<(String, u64)> =
            snap_names(&s).iter().map(|n| (n.clone(), s.fns[n].body)).collect();
        let getter_body = s.fns["__repl_g_x"].body;
        let swapped = s.stats.swapped;
        let out = lines_of(&mut s, "y + 1");
        assert!(out.iter().any(|l| l.contains("2")), "{out:?}");
        assert_eq!(
            snap_names(&s).iter().map(|n| (n.clone(), s.fns[n].body)).collect::<Vec<_>>(),
            bodies
        );
        assert_eq!(s.fns["__repl_g_x"].body, getter_body);
        assert_eq!(s.stats.swapped, swapped);
    }

    #[test]
    fn compound_assign_snap_names_survive_failing_eval() {
        let mut s = ReplSession::new();
        lines_of(&mut s, "let x = 10;");
        lines_of(&mut s, "x += 5;");
        let snap0_body = s.fns["__repl_g_x_snap_0"].body;

        let out = lines_of(&mut s, "x += nope_xyz;");
        assert!(!out.is_empty(), "diagnostic expected");
        let out = lines_of(&mut s, "x");
        assert!(out.iter().any(|l| l.contains("15")), "{out:?}");

        lines_of(&mut s, "x *= 2;");
        let out = lines_of(&mut s, "x");
        assert!(out.iter().any(|l| l.contains("30")), "{out:?}");
        assert_eq!(snap_names(&s), vec!["__repl_g_x_snap_0", "__repl_g_x_snap_1"]);
        assert_eq!(s.fns["__repl_g_x_snap_0"].body, snap0_body);
    }

    #[test]
    fn shared_cached_lir_survives_reuse_untouched_and_cache_repopulates() {
        let mut s = ReplSession::new();
        lines_of(&mut s, "let a = 2;");
        let retained = s.cached_lir.clone().expect("cache populated after first eval");
        let before = format!("{:?}", retained.as_ref());
        let statics_ptr = retained.statics.as_ptr();
        let functions_ptr = retained.functions.as_ptr();

        let out = lines_of(&mut s, "a + 4");

        assert!(out.iter().any(|l| l.contains("6")), "{out:?}");
        assert_eq!(format!("{:?}", retained.as_ref()), before);
        assert_eq!(retained.statics.as_ptr(), statics_ptr);
        assert_eq!(retained.functions.as_ptr(), functions_ptr);
        let cached = s.cached_lir.clone().expect("cache populated after shared reuse");
        assert!(!std::sync::Arc::ptr_eq(&cached, &retained), "cache should hold the new module");
    }

    fn fp_map(entries: &[(&str, u64)]) -> BTreeMap<std::sync::Arc<str>, Vec<u64>> {
        entries.iter().map(|(n, f)| (std::sync::Arc::from(*n), vec![*f])).collect()
    }

    fn sig_map(entries: &[(&str, &str)]) -> BTreeMap<std::sync::Arc<str>, Vec<String>> {
        entries.iter().map(|(n, s)| (std::sync::Arc::from(*n), vec![s.to_string()])).collect()
    }

    #[test]
    fn semantic_changed_trailing_expr_only_marks_eval_fn() {
        let prev_fp = fp_map(&[("addOne", 7)]);
        let curr_fp = fp_map(&[("addOne", 7), ("__repl_eval", 9)]);
        let prev_sig = sig_map(&[("addOne", "sig")]);
        let curr_sig = sig_map(&[("addOne", "sig")]);
        let globals = BTreeSet::new();
        let changed = semantic_changed(
            &prev_fp, &curr_fp, &prev_sig, &curr_sig, &globals, &globals, false,
        );
        assert_eq!(changed, Some(BTreeSet::from(["__repl_eval".to_string()])));
    }

    #[test]
    fn semantic_changed_body_edit_marks_fn_and_snap_churn_stays_cached() {
        let prev_fp = fp_map(&[("f", 1), ("__repl_g_x", 2), ("__repl_g_x_snap_0", 3)]);
        let curr_fp = fp_map(&[("f", 4), ("__repl_g_x", 5), ("__repl_g_x_snap_1", 3)]);
        let prev_sig = sig_map(&[("f", "sig")]);
        let curr_sig = sig_map(&[("f", "sig")]);
        let globals = BTreeSet::from(["x".to_string()]);
        let changed = semantic_changed(
            &prev_fp, &curr_fp, &prev_sig, &curr_sig, &globals, &globals, false,
        );
        assert_eq!(
            changed,
            Some(BTreeSet::from([
                "__repl_g_x".to_string(),
                "__repl_g_x_snap_0".to_string(),
                "__repl_g_x_snap_1".to_string(),
                "f".to_string(),
            ]))
        );
    }

    #[test]
    fn semantic_changed_structural_cases_return_none() {
        let globals = BTreeSet::new();
        let base_fp = fp_map(&[("f", 1)]);
        let base_sig = sig_map(&[("f", "sig")]);
        let added_sig = sig_map(&[("f", "sig"), ("g", "sig")]);
        assert_eq!(
            semantic_changed(
                &base_fp,
                &fp_map(&[("f", 1), ("g", 2)]),
                &base_sig,
                &added_sig,
                &globals,
                &globals,
                false,
            ),
            None
        );
        assert_eq!(
            semantic_changed(
                &base_fp,
                &base_fp,
                &base_sig,
                &sig_map(&[("f", "other")]),
                &globals,
                &globals,
                false,
            ),
            None
        );
        assert_eq!(
            semantic_changed(
                &base_fp,
                &base_fp,
                &base_sig,
                &base_sig,
                &globals,
                &BTreeSet::from(["x".to_string()]),
                false,
            ),
            None
        );
        assert_eq!(
            semantic_changed(&base_fp, &base_fp, &base_sig, &base_sig, &globals, &globals, true),
            None
        );
    }

    #[test]
    fn fingerprint_maps_distinguish_duplicate_fn_bodies() {
        let module = frontend::parser::Parser::parse_module_all(
            "fn f(): Int { return 1; }\nfn f(): Int { return 2; }\n",
        )
        .unwrap();
        let (fps, sigs) = fingerprint_maps(&module);
        assert_eq!(fps["f"].len(), 2);
        assert_ne!(fps["f"][0], fps["f"][1]);
        assert_eq!(sigs["f"].len(), 1);
    }

    #[test]
    fn trailing_expr_after_fn_def_reuses_prev_fingerprints() {
        let mut s = ReplSession::new();
        let out = lines_of(&mut s, "fn addOne(x: Int): Int { return x + 1; }");
        assert!(!out.iter().any(|l| l.contains("undefined")), "{out:?}");
        let before = s.prev_fingerprints.get("addOne").cloned().expect("addOne recorded");
        let out = lines_of(&mut s, "addOne(41)");
        assert!(out.iter().any(|l| l.contains("42")), "{out:?}");
        assert_eq!(s.prev_fingerprints.get("addOne"), Some(&before));
        assert!(s.prev_fingerprints.contains_key("__repl_eval"));
    }

    #[test]
    fn redefined_fn_with_error_body_surfaces_error() {
        let mut s = ReplSession::new();
        lines_of(&mut s, "fn f(): Int { return 1; }");
        let out = lines_of(&mut s, "fn f(): Int { return missingReplB; }");
        assert!(out.iter().any(|l| l.contains("missingReplB")), "{out:?}");
    }

    #[test]
    fn let_dependent_fn_error_is_caught() {
        let mut s = ReplSession::new();
        lines_of(&mut s, "let gx = 3;");
        lines_of(&mut s, "fn getGx(): Int { return gx; }");
        let out = lines_of(&mut s, "getGx()");
        assert!(out.iter().any(|l| l.contains("3")), "{out:?}");
        let out = lines_of(&mut s, "fn badGx(): Int { return gx + missingReplC; }");
        assert!(out.iter().any(|l| l.contains("missingReplC")), "{out:?}");
    }

    #[test]
    fn error_eval_clears_semantic_state_and_next_good_eval_works() {
        let mut s = ReplSession::new();
        lines_of(&mut s, "fn h(): Int { return 1; }");
        assert!(!s.prev_fingerprints.is_empty());
        let out = lines_of(&mut s, "fn h(): Int { return missingReplD; }");
        assert!(out.iter().any(|l| l.contains("missingReplD")), "{out:?}");
        assert!(s.prev_fingerprints.is_empty());
        assert!(s.prev_sigs.is_empty());
        let out = lines_of(&mut s, "h()");
        assert!(out.iter().any(|l| l.contains("1")), "{out:?}");
        assert!(!s.prev_fingerprints.is_empty());
    }
}
